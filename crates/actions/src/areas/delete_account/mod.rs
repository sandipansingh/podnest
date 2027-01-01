//! Deleting an account: one's own, or one that is in no team any more.
//!
//! What the person did stays in the history with their ID. The name and email of that ID are then
//! only in the event that deleted the account.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{invites, members, scim_users, teams, users},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    account::is_run_by_company,
    password::{AccountRef, account, find_user},
    sso::check_cannot_join_again,
};
use crate::{Action, Change, Cx, ROLE_OWNER, Risk, Target, Undo, instance_team, register_action};

/// The list of accounts in no team, and each one in it.
pub async fn install_target(db: &impl ConnectionTrait) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "user",
        id: None,
    })
}

/// User sync would not know that the account is gone.
async fn check_not_synced(tx: &WriteTx, user_id: &str) -> Result<()> {
    let synced = scim_users::Entity::find().filter(scim_users::Column::UserId.eq(user_id));
    if synced.count(&**tx).await? > 0 || is_run_by_company(&**tx, user_id).await? {
        return Err(Error::conflict("A company manages this account. Ask them to delete it."));
    }
    Ok(())
}

/// Every team keeps somebody who can look after it.
async fn check_not_last_owner(tx: &WriteTx, user_id: &str) -> Result<()> {
    let whole_team = || {
        members::Entity::find()
            .filter(members::Column::RoleId.eq(ROLE_OWNER))
            .filter(members::Column::ProjectId.is_null())
            .filter(members::Column::EnvironmentId.is_null())
            .filter(members::Column::EndsAt.is_null())
    };
    let owned = whole_team().filter(members::Column::UserId.eq(user_id)).all(&**tx).await?;
    for team_id in owned.into_iter().map(|member| member.team_id) {
        let others = whole_team()
            .filter(members::Column::TeamId.eq(&*team_id))
            .filter(members::Column::UserId.ne(user_id));
        let others = others.all(&**tx).await?.into_iter().map(|member| member.user_id);
        let active = users::Entity::find()
            .filter(users::Column::Id.is_in(others))
            .filter(users::Column::DisabledAt.is_null());
        if active.count(&**tx).await? == 0 {
            let team = teams::Entity::find_by_id(team_id).one(&**tx).await?;
            let name = team.map(|team| team.name).unwrap_or_default();
            return Err(Error::conflict(format!(
                "You are the last Owner of the team {name}. Make somebody else an Owner first, or \
                 delete the team."
            )));
        }
    }
    Ok(())
}

async fn preview(tx: &WriteTx, user_id: &str) -> Result<Change> {
    check_not_synced(tx, user_id).await?;
    let user = find_user(tx, user_id).await?;
    Ok(Change {
        before: json!({ "name": user.name, "email": user.email }),
        warnings: vec![
            "Roles, API keys, passkeys and sign-ins of this account are deleted with it."
                .to_owned(),
        ],
        ..Default::default()
    })
}

/// Everything else that belongs to the account goes with its row.
async fn delete(tx: &WriteTx, user_id: &str) -> Result<(AccountRef, Undo)> {
    let user = find_user(tx, user_id).await?;
    // Or the person could come back to their teams with an invite that nobody thinks of.
    let joined = members::Entity::find().filter(members::Column::UserId.eq(user_id));
    let teams = joined.all(&**tx).await?.into_iter().map(|member| member.team_id);
    invites::Entity::delete_many()
        .filter(invites::Column::TeamId.is_in(teams))
        .filter(invites::Column::Email.eq(user.email))
        .filter(invites::Column::UsedAt.is_null())
        .exec(&**tx)
        .await?;
    users::Entity::delete_by_id(user_id).exec(&**tx).await?;
    let reason = "The account is gone for good. Invite the person again instead.".to_owned();
    Ok((AccountRef { id: user_id.to_owned() }, Undo::Impossible { reason }))
}

#[derive(Serialize, Deserialize)]
pub struct DeleteOwnAccount {
    pub user_id: String,
}

register_action!(DeleteOwnAccount);

#[async_trait]
impl Action for DeleteOwnAccount {
    const NAME: &'static str = "me.delete";
    const PERMISSION: &'static str = "me.delete";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_not_last_owner(tx, &self.user_id).await?;
        preview(tx, &self.user_id).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        // Not in the preview, which cannot open the settings of a company login.
        check_cannot_join_again(cx, tx, &find_user(tx, &self.user_id).await?.email).await?;
        delete(tx, &self.user_id).await
    }
}

/// For the Owner of the install: an account that is left over, because its person is in no team.
#[derive(Serialize, Deserialize)]
pub struct DeleteAccount {
    pub user_id: String,
}

register_action!(DeleteAccount);

#[async_trait]
impl Action for DeleteAccount {
    const NAME: &'static str = "people.delete";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Target { id: Some(self.user_id.clone()), ..install_target(&**tx).await? })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("*".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let joined = members::Entity::find().filter(members::Column::UserId.eq(&*self.user_id));
        if joined.count(&**tx).await? > 0 {
            return Err(Error::conflict(
                "This person is still in a team. Only they can delete their account.",
            ));
        }
        let mut change = preview(tx, &self.user_id).await?;
        let again = "If a company login lets new people join, this person can come back with it.";
        change.warnings.push(again.to_owned());
        Ok(change)
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        delete(tx, &self.user_id).await
    }
}
