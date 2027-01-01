//! Secret addresses that start a deploy of the newest commit, such as for a CMS or a script.
//!
//! Whoever knows one can deploy, so making one is Risky and needs that permission too.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::deploy_hooks,
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, register_action};

#[derive(Serialize, Deserialize)]
pub struct CreateDeployHook {
    id: String,
    /// The caller makes the token, and only its hash gets here.
    token_hash: String,
    service_id: String,
    name: String,
}

impl CreateDeployHook {
    pub fn new(service_id: String, name: String, token_hash: String) -> Self {
        Self { id: new_id("dhk"), token_hash, service_id, name }
    }
}

register_action!(CreateDeployHook);

#[async_trait]
impl Action for CreateDeployHook {
    const NAME: &'static str = "deploy_hooks.create";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.service_id, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("deploys.create".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if !matches!(found.service.kind, ServiceKind::App | ServiceKind::Compose) {
            return Err(Error::conflict("Only an app or a Compose project has deploy hooks."));
        }
        let after = describe(&clean_name(&self.name)?, &self.service_id);
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = clean_name(&self.name)?;
        let undo = Undo::Run {
            action: DeleteDeployHook::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&name, &self.service_id),
        };
        let row = deploy_hooks::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(self.service_id.clone()),
            name: Set(name),
            token_hash: Set(self.token_hash.clone()),
            last_used_at: Set(None),
        };
        deploy_hooks::Entity::insert(row).exec_without_returning(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Its address stops working at once.
#[derive(Serialize, Deserialize)]
pub struct DeleteDeployHook {
    pub id: String,
}

register_action!(DeleteDeployHook);

#[async_trait]
impl Action for DeleteDeployHook {
    const NAME: &'static str = "deploy_hooks.delete";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let row = find(tx, &self.id).await?;
        target(tx, &row.service_id, &row.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        Ok(Change { before: describe(&row.name, &row.service_id), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        deploy_hooks::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let again = RestoreDeployHook(CreateDeployHook {
            id: row.id,
            token_hash: row.token_hash,
            service_id: row.service_id,
            name: row.name,
        });
        let undo = Undo::Run {
            action: RestoreDeployHook::NAME,
            args: serde_json::to_value(again).internal()?,
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Takes a delete back. The same address works again.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct RestoreDeployHook(CreateDeployHook);

register_action!(RestoreDeployHook);

#[async_trait]
impl Action for RestoreDeployHook {
    const NAME: &'static str = "deploy_hooks.restore";
    const PERMISSION: &'static str = CreateDeployHook::PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.needs(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.0.apply(cx, tx).await
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<deploy_hooks::Model> {
    let row = deploy_hooks::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("deploy hook"))
}

async fn target(tx: &WriteTx, service_id: &str, id: &str) -> Result<Target> {
    Ok(Found::find_active(&**tx, service_id).await?.place.target("deploy_hook", id))
}

fn describe(name: &str, service_id: &str) -> Value {
    json!({ "name": name, "service_id": service_id })
}
