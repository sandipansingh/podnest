//! Help for somebody who cannot sign in any more, from the Owner of the install.
//!
//! It is as good as taking over the account. So it needs every right in the first team and in each
//! team of that person, or the Owner would get into a team that is not theirs.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, members, passkeys, roles, sessions, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::is_run_by_company;
use crate::{
    Access, Action, Actor, Change, Cx, GIVE_ACCESS, Risk, Target, Undo,
    areas::{
        password::{AccountRef, account, find_user},
        sign_in_with::works,
    },
    instance_team, register_action,
};

/// Every right, in the first team and wherever the person has a role. And none that ends by itself,
/// because whoever makes the link could keep the account after their last day.
async fn every_right(db: &impl ConnectionTrait, user_id: &str) -> Result<Vec<(String, Target)>> {
    let first = instance_team(db).await?;
    let joined =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).all(db).await?;
    let mut teams: Vec<_> = joined.into_iter().map(|member| member.team_id).collect();
    teams.push(first);
    teams.sort();
    teams.dedup();
    let whole = |team_id| Target {
        team_id,
        project_id: None,
        environment_id: None,
        kind: "user",
        id: Some(user_id.to_owned()),
    };
    let needs = |team: String| ["*", GIVE_ACCESS].map(|all| (all.to_owned(), whole(team.clone())));
    Ok(teams.into_iter().flat_map(needs).collect())
}

/// Refuses for whoever has every right somewhere, for an account of a company, and for one that is
/// switched off. Asked again when the link is used, because that is later.
async fn check_can_be_helped(db: &impl ConnectionTrait, user_id: &str) -> Result<()> {
    let user = users::Entity::find_by_id(user_id).one(db).await?;
    if user.ok_or_else(|| Error::not_found("user"))?.disabled_at.is_some() {
        return Err(Error::conflict("This account is switched off."));
    }
    let joined =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).all(db).await?;
    let roles = roles::Entity::find()
        .filter(roles::Column::Id.is_in(joined.iter().map(|member| &member.role_id)));
    let everything = |role: &roles::Model| {
        role.permissions.0.as_array().is_some_and(|all| all.iter().any(|one| one == "*"))
    };
    if roles.all(db).await?.iter().any(everything) {
        return Err(Error::conflict(
            "This person is an Owner. Only the server's terminal can help them, with \
             \"podnest-admin\".",
        ));
    }
    if is_run_by_company(db, user_id).await? {
        return Err(Error::conflict("A company manages this account. Ask them to help."));
    }
    Ok(())
}

/// Asked when a link is used. The one who made it may have lost their rights since then, or the
/// person may have joined a team in which the maker has none.
pub(super) async fn check_may_still_help(
    tx: &WriteTx,
    maker: &str,
    user_id: &str,
    now_ms: i64,
) -> Result<()> {
    check_can_be_helped(&**tx, user_id).await?;
    let access = Access::load(&**tx, &Actor::person(maker, None), now_ms).await?;
    let needs = every_right(&**tx, user_id).await?;
    if !access.is_active() || !needs.iter().all(|(all, target)| access.allows(all, target)) {
        return Err(Error::conflict("This link does not work any more. Ask for a new one."));
    }
    Ok(())
}

/// Writes down that the Owner made a link for a new password. The caller makes the link, which is
/// not kept anywhere.
#[derive(Serialize, Deserialize)]
pub struct HelpWithPassword {
    pub user_id: String,
}

register_action!(HelpWithPassword);

#[async_trait]
impl Action for HelpWithPassword {
    const NAME: &'static str = "people.password_link";
    const PERMISSION: &'static str = "members.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        every_right(&**tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_can_be_helped(&**tx, &self.user_id).await?;
        Ok(Change {
            after: json!({ "email": find_user(tx, &self.user_id).await?.email }),
            warnings: vec![
                "Whoever has the link can choose the password of this account.".to_owned(),
            ],
            ..Default::default()
        })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        let reason = "The link ends by itself after a day.".to_owned();
        Ok((AccountRef { id: self.user_id.clone() }, Undo::Impossible { reason }))
    }
}

/// Switches off the two-factor codes and removes the passkeys of somebody who lost their phone.
#[derive(Serialize, Deserialize)]
pub struct HelpWithLostPhone {
    pub user_id: String,
}

register_action!(HelpWithLostPhone);

#[async_trait]
impl Action for HelpWithLostPhone {
    const NAME: &'static str = "people.reset_two_factor";
    const PERMISSION: &'static str = "members.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        every_right(&**tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_can_be_helped(&**tx, &self.user_id).await?;
        let user = find_user(tx, &self.user_id).await?;
        let keys = passkeys::Entity::find()
            .filter(passkeys::Column::UserId.eq(&*self.user_id))
            .count(&**tx)
            .await?;
        if user.totp_sealed.is_none() && keys == 0 {
            return Err(Error::conflict("This account has neither two-factor codes nor passkeys."));
        }
        if user.password_hash.is_none() && !has_other_account(tx, &self.user_id).await? {
            return Err(Error::conflict(
                "This person signs in only with a passkey. Give them a link for a new password \
                 first.",
            ));
        }
        Ok(Change {
            before: json!({ "two_factor": user.totp_sealed.is_some(), "passkeys": keys }),
            after: json!({ "two_factor": false, "passkeys": 0 }),
            warnings: vec!["They are signed out everywhere.".to_owned()],
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        let mut user = find_user(tx, &self.user_id).await?.into_active_model();
        user.totp_sealed = Set(None);
        user.update(&**tx).await?;
        passkeys::Entity::delete_many()
            .filter(passkeys::Column::UserId.eq(&*self.user_id))
            .exec(&**tx)
            .await?;
        // The lost phone may still be signed in.
        sessions::Entity::delete_many()
            .filter(sessions::Column::UserId.eq(&*self.user_id))
            .exec(&**tx)
            .await?;
        let reason = "The old codes and passkeys are not kept. They can set up new ones.";
        Ok((
            AccountRef { id: self.user_id.clone() },
            Undo::Impossible { reason: reason.to_owned() },
        ))
    }
}

async fn has_other_account(tx: &WriteTx, user_id: &str) -> Result<bool> {
    let all = linked_accounts::Entity::find().filter(linked_accounts::Column::UserId.eq(user_id));
    for account in all.all(&**tx).await? {
        if works(&**tx, &account).await? {
            return Ok(true);
        }
    }
    Ok(false)
}
