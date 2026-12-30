//! Only the server's terminal uses these. Whoever has that already controls the server, so there is
//! no route for them.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{members, passkeys, sessions, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// Sets a new password and ends every session of the account.
#[derive(Serialize, Deserialize)]
pub struct ResetPassword {
    pub user_id: String,
    /// Already hashed, so that the password itself is never saved.
    #[serde(with = "for_sealing")]
    pub password_hash: Secret,
}

register_action!(ResetPassword);

#[async_trait]
impl Action for ResetPassword {
    const NAME: &'static str = "system.reset_password";
    const PERMISSION: &'static str = "system.recover";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let sessions = sessions::Entity::find()
            .filter(sessions::Column::UserId.eq(&self.user_id))
            .count(&**tx)
            .await?;
        Ok(Change { after: json!({ "sessions_ended": sessions }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let mut user = find(tx, &self.user_id).await?.into_active_model();
        user.password_hash = Set(Some(self.password_hash.expose().to_owned().into()));
        user.update(&**tx).await?;
        end_sessions(tx, &self.user_id).await?;
        Ok(((), Undo::Impossible { reason: "The old password is not kept.".to_owned() }))
    }
}

/// Switches off two-factor codes and removes the passkeys, for somebody who lost their phone. The
/// password still works.
#[derive(Serialize, Deserialize)]
pub struct ResetTwoFactor {
    pub user_id: String,
}

register_action!(ResetTwoFactor);

#[async_trait]
impl Action for ResetTwoFactor {
    const NAME: &'static str = "system.reset_two_factor";
    const PERMISSION: &'static str = "system.recover";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let user = find(tx, &self.user_id).await?;
        let keys = passkeys::Entity::find()
            .filter(passkeys::Column::UserId.eq(&self.user_id))
            .count(&**tx)
            .await?;
        Ok(Change {
            before: json!({ "two_factor": user.totp_sealed.is_some(), "passkeys": keys }),
            after: json!({ "two_factor": false, "passkeys": 0 }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let mut user = find(tx, &self.user_id).await?.into_active_model();
        user.totp_sealed = Set(None);
        user.update(&**tx).await?;
        passkeys::Entity::delete_many()
            .filter(passkeys::Column::UserId.eq(&self.user_id))
            .exec(&**tx)
            .await?;
        // The lost phone may still be signed in.
        end_sessions(tx, &self.user_id).await?;
        let reason = "The old codes and passkeys are not kept. Set them up again.";
        Ok(((), Undo::Impossible { reason: reason.to_owned() }))
    }
}

/// Changes the email that somebody signs in with. The email must already be a clean one.
#[derive(Serialize, Deserialize)]
pub struct ChangeEmail {
    pub user_id: String,
    pub email: String,
}

register_action!(ChangeEmail);

#[async_trait]
impl Action for ChangeEmail {
    const NAME: &'static str = "system.change_email";
    const PERMISSION: &'static str = "system.recover";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let user = find(tx, &self.user_id).await?;
        let taken = users::Entity::find().filter(users::Column::Email.eq(&self.email));
        if taken.one(&**tx).await?.is_some() {
            return Err(Error::conflict(format!(
                "An account already has the email {}.",
                self.email
            )));
        }
        Ok(Change {
            before: json!({ "email": user.email }),
            after: json!({ "email": self.email }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let mut user = find(tx, &self.user_id).await?.into_active_model();
        user.email = Set(self.email.clone());
        user.update(&**tx).await?;
        // Undo is open to Owners in the dashboard, but only the terminal may hand over an account.
        let reason = "Change it again on the server, with \"podnest-admin change-email\".";
        Ok(((), Undo::Impossible { reason: reason.to_owned() }))
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<users::Model> {
    let user = users::Entity::find_by_id(id).one(&**tx).await?;
    user.ok_or_else(|| Error::not_found("account"))
}

/// The record belongs to the person's first team, where its Owner sees it.
async fn target(tx: &WriteTx, user_id: &str) -> Result<Target> {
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

async fn end_sessions(tx: &WriteTx, user_id: &str) -> Result<()> {
    sessions::Entity::delete_many()
        .filter(sessions::Column::UserId.eq(user_id))
        .exec(&**tx)
        .await?;
    Ok(())
}
