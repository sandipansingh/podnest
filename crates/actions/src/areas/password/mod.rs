//! A person's own password and sessions. Checking and hashing passwords is up to the caller,
//! because it is slow and must not happen while the database is locked.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, members, passkeys, sessions, sso_connections, teams, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::sign_in_with::works;
use crate::{Action, Change, Cx, ROLE_OWNER, Risk, Target, Undo, register_action};

/// The account of a person, as what a change is about. The record goes to their first team.
pub async fn account(tx: &WriteTx, user_id: &str) -> Result<Target> {
    let member = members::Entity::find()
        .filter(members::Column::UserId.eq(user_id))
        .order_by_asc(members::Column::Id)
        .one(&**tx)
        .await?;
    Ok(Target {
        team_id: member.map(|member| member.team_id).unwrap_or_default(),
        project_id: None,
        environment_id: None,
        kind: "user",
        id: Some(user_id.to_owned()),
    })
}

pub async fn find_user(tx: &WriteTx, user_id: &str) -> Result<users::Model> {
    let user = users::Entity::find_by_id(user_id).one(&**tx).await?;
    user.ok_or_else(|| Error::not_found("user"))
}

/// Whether one of the person's teams allows only company login. Then no password, code or passkey
/// lets them in.
pub async fn needs_company_login(db: &impl ConnectionTrait, user_id: &str) -> Result<bool> {
    Ok(!strict_teams(db, user_id).await?.is_empty())
}

/// The IDs of the teams that let this person in only with their company login.
///
/// An Owner of such a team is let in anyway, or nobody could repair a company login that is broken.
/// Not one whose access ends by itself: every team also has an Owner who stays.
pub async fn strict_teams(db: &impl ConnectionTrait, user_id: &str) -> Result<Vec<String>> {
    let joined =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).all(db).await?;
    let strict = teams::Entity::find()
        .filter(teams::Column::Id.is_in(joined.iter().map(|member| &member.team_id)))
        .filter(teams::Column::RequireSso.eq(true))
        .all(db)
        .await?;
    let owns = |team: &teams::Model| {
        let mut own = joined.iter().filter(|member| member.team_id == team.id);
        own.any(|member| {
            member.role_id == ROLE_OWNER && member.project_id.is_none() && member.ends_at.is_none()
        })
    };
    Ok(strict.into_iter().filter(|team| !owns(team)).map(|team| team.id).collect())
}

/// The ways the person has to sign in now, so that nobody removes the last one: the IDs of their
/// passkeys and connected accounts, and `password`. In a strict team only its own company login
/// counts, because the others do not let the person in.
pub async fn ways_in(tx: &WriteTx, user_id: &str) -> Result<Vec<String>> {
    let strict = strict_teams(&**tx, user_id).await?;
    let mut ways = Vec::new();
    if strict.is_empty() {
        if find_user(tx, user_id).await?.password_hash.is_some() {
            ways.push("password".to_owned());
        }
        let passkeys = passkeys::Entity::find().filter(passkeys::Column::UserId.eq(user_id));
        ways.extend(passkeys.all(&**tx).await?.into_iter().map(|passkey| passkey.id));
    }
    let linked =
        linked_accounts::Entity::find().filter(linked_accounts::Column::UserId.eq(user_id));
    for account in linked.all(&**tx).await? {
        let counts = strict.is_empty() || is_login_of(tx, &account, &strict).await?;
        if counts && works(&**tx, &account).await? {
            ways.push(account.id);
        }
    }
    Ok(ways)
}

/// Whether the account is one at the company login of one of these teams.
async fn is_login_of(
    tx: &WriteTx,
    account: &linked_accounts::Model,
    teams: &[String],
) -> Result<bool> {
    let mut parts = account.provider.split(':');
    let (Some("sso"), Some(id)) = (parts.next(), parts.next()) else { return Ok(false) };
    let found = sso_connections::Entity::find_by_id(id).one(&**tx).await?;
    Ok(found.is_some_and(|found| teams.contains(&found.team_id)))
}

#[derive(Debug, Serialize)]
pub struct AccountRef {
    /// The person's ID.
    pub id: String,
}

/// Sets a new password and ends the person's other sessions.
#[derive(Serialize, Deserialize)]
pub struct ChangePassword {
    user_id: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    new_hash: Secret,
    /// The hash that the given password was checked against. Empty for a reset.
    #[serde(with = "podnest_core::secret::for_sealing")]
    checked_hash: Secret,
    keep_session: Option<String>,
}

impl ChangePassword {
    /// After the person has typed in their current password, which has the hash `checked_hash`.
    pub fn new(
        user_id: impl Into<String>,
        new_hash: String,
        checked_hash: String,
        keep_session: Option<String>,
    ) -> Self {
        Self {
            user_id: user_id.into(),
            new_hash: new_hash.into(),
            checked_hash: checked_hash.into(),
            keep_session,
        }
    }

    /// For a forgotten password. Only for the command on the server, run as `Actor::system`: it
    /// checks no password.
    pub fn reset(user_id: impl Into<String>, new_hash: String) -> Self {
        Self::new(user_id, new_hash, String::new(), None)
    }
}

register_action!(ChangePassword);

#[async_trait]
impl Action for ChangePassword {
    const NAME: &'static str = "me.change_password";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let user = find_user(tx, &self.user_id).await?;
        let checked = self.checked_hash.expose();
        let now = user.password_hash.as_ref().map(|hash| hash.as_str());
        if !checked.is_empty() && now != Some(checked) {
            return Err(Error::conflict("The password was changed in the meantime."));
        }
        let signed_out = match self.keep_session {
            Some(_) => "You are signed out everywhere else.",
            None => "The person is signed out everywhere.",
        };
        Ok(Change {
            after: json!({ "password": "changed" }),
            warnings: vec![signed_out.to_owned()],
            ..Default::default()
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        let mut user = find_user(tx, &self.user_id).await?.into_active_model();
        user.password_hash = Set(Some(self.new_hash.expose().to_owned().into()));
        user.update(&**tx).await?;
        let mut others =
            sessions::Entity::delete_many().filter(sessions::Column::UserId.eq(&*self.user_id));
        if let Some(keep) = &self.keep_session {
            others = others.filter(sessions::Column::Id.ne(keep.as_str()));
        }
        others.exec(&**tx).await?;
        let reason = "The old password is not kept. Change it again instead.".to_owned();
        Ok((AccountRef { id: self.user_id.clone() }, Undo::Impossible { reason }))
    }
}

#[derive(Debug, Serialize)]
pub struct SessionRef {
    pub id: String,
}

/// Signs the person out in one place.
#[derive(Serialize, Deserialize)]
pub struct EndSession {
    pub user_id: String,
    pub id: String,
}

impl EndSession {
    async fn find(&self, tx: &WriteTx) -> Result<sessions::Model> {
        sessions::Entity::find_by_id(&self.id)
            .filter(sessions::Column::UserId.eq(&*self.user_id))
            .one(&**tx)
            .await?
            .ok_or_else(|| Error::not_found("session"))
    }
}

register_action!(EndSession);

#[async_trait]
impl Action for EndSession {
    const NAME: &'static str = "me.end_session";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = SessionRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let session = self.find(tx).await?;
        let before = json!({ "ip": session.ip, "user_agent": session.user_agent });
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(SessionRef, Undo)> {
        let session = self.find(tx).await?;
        sessions::Entity::delete_by_id(&session.id).exec(&**tx).await?;
        let reason = "A session that ended cannot come back. Sign in again.".to_owned();
        Ok((SessionRef { id: session.id }, Undo::Impossible { reason }))
    }
}
