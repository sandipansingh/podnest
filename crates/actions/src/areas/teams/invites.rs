//! Links with which someone joins a team.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{invites, members, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    check_place, ends,
    members::{Membership, join},
    roles,
};
use crate::{
    Action, Actor, Change, Cx, GIVE_ACCESS, Risk, Target, Undo, audit::record_at, register_action,
};

pub const VALID_DAYS: i64 = 7;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What an invite gives back. The link is shown only this once.
#[derive(Serialize)]
pub struct MadeInvite {
    pub id: String,
    pub url: String,
}

impl std::fmt::Debug for MadeInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MadeInvite").field("id", &self.id).finish_non_exhaustive()
    }
}

/// Makes a link for one person. An earlier one for the same person and place stops working.
#[derive(Clone, Serialize, Deserialize)]
pub struct CreateInvite {
    id: String,
    pub team_id: String,
    pub email: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
    /// When the access ends by itself. Empty means never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<i64>,
    /// Only for the audit log. Whoever runs this sends the email.
    #[serde(default)]
    pub send_email: bool,
    /// The whole link, with the token in it.
    #[serde(with = "for_sealing")]
    url: Secret,
    token_hash: String,
}

impl CreateInvite {
    pub fn new(
        team_id: impl Into<String>,
        email: impl Into<String>,
        role_id: impl Into<String>,
        url: impl Into<String>,
        token_hash: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("inv"),
            team_id: team_id.into(),
            email: email.into(),
            role_id: role_id.into(),
            project_id: None,
            environment_id: None,
            ends_at: None,
            send_email: false,
            url: Secret::from(url.into()),
            token_hash: token_hash.into(),
        }
    }
}

register_action!(CreateInvite);

#[async_trait]
impl Action for CreateInvite {
    const NAME: &'static str = "invites.create";
    const PERMISSION: &'static str = "invites.create";
    const RISK: Risk = Risk::Risky;
    type Output = MadeInvite;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.id, &self.team_id, &self.project_id, &self.environment_id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        let mut needs = roles::grants(tx, &self.team_id, &self.role_id, &target).await?;
        needs.push((GIVE_ACCESS.to_owned(), target));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (project_id, environment_id) =
            (self.project_id.as_deref(), self.environment_id.as_deref());
        check_place(tx, &self.team_id, project_id, environment_id).await?;
        let user = users::Entity::find().filter(users::Column::Email.eq(&*self.email));
        if let Some(user) = user.one(&**tx).await? {
            // Says nothing about people who only have an account in another team.
            let there = members::Entity::find()
                .filter(members::Column::TeamId.eq(&*self.team_id))
                .filter(members::Column::UserId.eq(user.id));
            if there.one(&**tx).await?.is_some() {
                let message = "This person is already in the team. Change their role instead.";
                return Err(Error::conflict(message));
            }
        }
        let after = describe(
            tx,
            &self.team_id,
            &self.email,
            &self.role_id,
            &self.project_id,
            &self.environment_id,
        );
        let warnings = if self.earlier(tx).await?.is_empty() {
            Vec::new()
        } else {
            vec!["The earlier invite for this person stops working.".to_owned()]
        };
        let mut after = after.await?;
        ends::show(&mut after, self.ends_at);
        if self.send_email {
            after["email_sent"] = json!(true);
        }
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(MadeInvite, Undo)> {
        ends::check_is_ahead(self.ends_at, cx)?;
        for invite in self.earlier(tx).await? {
            invites::Entity::delete_by_id(invite.id).exec(&**tx).await?;
        }
        let invite = invites::Model {
            id: self.id.clone(),
            team_id: self.team_id.clone(),
            email: self.email.clone(),
            role_id: self.role_id.clone(),
            project_id: self.project_id.clone(),
            environment_id: self.environment_id.clone(),
            token_hash: self.token_hash.clone(),
            expires_at: cx.clock.now_ms() + VALID_DAYS * DAY_MS,
            used_at: None,
            ends_at: self.ends_at,
        };
        let expects = describe_row(tx, &invite).await?;
        let row = invite.into_active_model().reset_all();
        invites::Entity::insert(row).exec_without_returning(&**tx).await?;
        let args = json!({ "id": self.id });
        let made = MadeInvite { id: self.id.clone(), url: self.url.expose().to_owned() };
        Ok((made, Undo::Run { action: DeleteInvite::NAME, args, expects }))
    }
}

impl CreateInvite {
    /// The whole link. Only the invited person may see it.
    pub fn url(&self) -> &str {
        self.url.expose()
    }

    async fn earlier(&self, tx: &WriteTx) -> Result<Vec<invites::Model>> {
        let mut open = invites::Entity::find()
            .filter(invites::Column::TeamId.eq(&*self.team_id))
            .filter(invites::Column::Email.eq(&*self.email))
            .filter(invites::Column::UsedAt.is_null())
            .all(&**tx)
            .await?;
        open.retain(|invite| {
            invite.project_id == self.project_id && invite.environment_id == self.environment_id
        });
        Ok(open)
    }
}

/// Takes an invite back. Its link stops working.
#[derive(Serialize, Deserialize)]
pub struct DeleteInvite {
    pub id: String,
}

register_action!(DeleteInvite);

#[async_trait]
impl Action for DeleteInvite {
    const NAME: &'static str = "invites.delete";
    const PERMISSION: &'static str = "invites.delete";
    const RISK: Risk = Risk::Risky;
    type Output = crate::Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let row = find(tx, &self.id).await?;
        Ok(target(&row.id, &row.team_id, &row.project_id, &row.environment_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe_row(tx, &find(tx, &self.id).await?).await?;
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(crate::Ref, Undo)> {
        invites::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let reason = "The link of a deleted invite never works again. Make a new one.".to_owned();
        Ok((crate::Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// The invite of a link, if it still works.
pub async fn find_open(
    db: &impl ConnectionTrait,
    token_hash: &str,
    now_ms: i64,
) -> Result<Option<invites::Model>> {
    let invite = invites::Entity::find()
        .filter(invites::Column::TokenHash.eq(token_hash))
        .filter(invites::Column::UsedAt.is_null())
        .filter(invites::Column::ExpiresAt.gt(now_ms))
        .filter(ends::still_ahead(invites::Column::EndsAt, now_ms));
    Ok(invite.one(db).await?)
}

/// Lets a person join with an invite, once. Returns the ID of the member. No permission is needed
/// besides the link, so the caller must have checked that this person has the invited email.
pub async fn accept(tx: &WriteTx, person: &Actor, token_hash: &str, now_ms: i64) -> Result<String> {
    let invite = find_open(&**tx, token_hash, now_ms).await?;
    let invite = invite.ok_or_else(|| Error::not_found("invite"))?;
    let new = Membership {
        project_id: invite.project_id.clone(),
        environment_id: invite.environment_id.clone(),
        ends_at: invite.ends_at,
        ..Membership::new(&invite.team_id, &person.id, &invite.role_id)
    };
    new.check(tx).await?;
    join(tx, &new).await?;
    let change = Change { after: describe_row(tx, &invite).await?, ..Default::default() };
    record_at(tx, now_ms, person, "invites.accept", &new.target(), &change).await?;
    let mut invite = invite.into_active_model();
    invite.used_at = Set(Some(now_ms));
    invite.update(&**tx).await?;
    Ok(new.id)
}

async fn find(tx: &WriteTx, id: &str) -> Result<invites::Model> {
    let invite = invites::Entity::find_by_id(id).one(&**tx).await?;
    invite.filter(|invite| invite.used_at.is_none()).ok_or_else(|| Error::not_found("invite"))
}

fn target(
    id: &str,
    team_id: &str,
    project_id: &Option<String>,
    environment_id: &Option<String>,
) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: project_id.clone(),
        environment_id: environment_id.clone(),
        kind: "invite",
        id: Some(id.to_owned()),
    }
}

async fn describe_row(tx: &WriteTx, row: &invites::Model) -> Result<Value> {
    let shown =
        describe(tx, &row.team_id, &row.email, &row.role_id, &row.project_id, &row.environment_id);
    let mut shown = shown.await?;
    ends::show(&mut shown, row.ends_at);
    Ok(shown)
}

async fn describe(
    tx: &WriteTx,
    team_id: &str,
    email: &str,
    role_id: &str,
    project_id: &Option<String>,
    environment_id: &Option<String>,
) -> Result<Value> {
    let role = roles::find(tx, team_id, role_id).await?;
    Ok(json!({
        "email": email,
        "role": role.name,
        "role_id": role.id,
        "project_id": project_id,
        "environment_id": environment_id,
    }))
}
