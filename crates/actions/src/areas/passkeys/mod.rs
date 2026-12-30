//! A person's passkeys. The caller has already checked the browser's answer.

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, passkeys, sso_connections},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::password::{account, find_user};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

#[derive(Debug, Serialize)]
pub struct PasskeyRef {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct AddPasskey {
    id: String,
    user_id: String,
    name: String,
    credential_id: String,
    public_key: String,
}

impl AddPasskey {
    /// `public_key` is what the passkey library wants to read back when the person signs in.
    pub fn new(user_id: String, name: String, credential_id: String, public_key: String) -> Self {
        Self { id: new_id("psk"), user_id, name, credential_id, public_key }
    }
}

register_action!(AddPasskey);

#[async_trait]
impl Action for AddPasskey {
    const NAME: &'static str = "me.add_passkey";
    const PERMISSION: &'static str = "me.update";
    // Whoever has it can sign in.
    const RISK: Risk = Risk::Risky;
    type Output = PasskeyRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let known = passkeys::Entity::find()
            .filter(passkeys::Column::CredentialId.eq(&*self.credential_id))
            .count(&**tx)
            .await?;
        if known > 0 {
            return Err(Error::conflict("This passkey was already added."));
        }
        let after = json!({ "passkey": self.id, "name": clean_name(&self.name)? });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(PasskeyRef, Undo)> {
        passkeys::Entity::insert(passkeys::ActiveModel {
            id: Set(self.id.clone()),
            user_id: Set(self.user_id.clone()),
            credential_id: Set(self.credential_id.clone()),
            public_key: Set(self.public_key.clone()),
            name: Set(clean_name(&self.name)?),
            last_used_at: Set(None),
        })
        .exec_without_returning(&**tx)
        .await?;
        let reason = "Remove the passkey instead.".to_owned();
        Ok((PasskeyRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

#[derive(Serialize, Deserialize)]
pub struct RemovePasskey {
    pub user_id: String,
    pub id: String,
}

register_action!(RemovePasskey);

#[async_trait]
impl Action for RemovePasskey {
    const NAME: &'static str = "me.remove_passkey";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = PasskeyRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let own = passkeys::Entity::find().filter(passkeys::Column::UserId.eq(&*self.user_id));
        let own = own.all(&**tx).await?;
        let passkey = own.iter().find(|passkey| passkey.id == self.id);
        let passkey = passkey.ok_or_else(|| Error::not_found("passkey"))?;
        if own.len() == 1 && find_user(tx, &self.user_id).await?.password_hash.is_none() {
            if !has_linked_account(tx, &self.user_id).await? {
                let message = "This passkey is your only way to sign in. Add another one first.";
                return Err(Error::conflict(message));
            }
        }
        let before = json!({ "passkey": passkey.id, "name": passkey.name });
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(PasskeyRef, Undo)> {
        passkeys::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        // It may have been removed because the phone was stolen.
        let reason = "A removed passkey does not come back. Add it again instead.".to_owned();
        Ok((PasskeyRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Whether the person can sign in with an account somewhere else. One of a company login, which has
/// `sso:<ID>` in its name, counts only while that company login is on.
async fn has_linked_account(tx: &WriteTx, user_id: &str) -> Result<bool> {
    let linked = linked_accounts::Entity::find()
        .filter(linked_accounts::Column::UserId.eq(user_id))
        .all(&**tx)
        .await?;
    for account in linked {
        let mut parts = account.provider.split(':');
        let (Some("sso"), Some(id)) = (parts.next(), parts.next()) else { return Ok(true) };
        let company = sso_connections::Entity::find_by_id(id).one(&**tx).await?;
        if company.is_some_and(|company| company.enabled) {
            return Ok(true);
        }
    }
    Ok(false)
}
