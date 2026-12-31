use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name};
use podnest_db::{
    WriteTx,
    kinds::ServiceKind,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        services::{Found, move_to},
        teams::limits,
    },
    register_action,
};

pub(super) async fn find(tx: &WriteTx, id: &str, in_bin: bool) -> Result<Found> {
    let found =
        if in_bin { Found::find(&**tx, id).await } else { Found::find_active(&**tx, id).await }?;
    if found.service.kind == ServiceKind::Template {
        Ok(found)
    } else {
        // The same words as for one that does not exist, so that strangers learn nothing.
        Err(Error::not_found("service"))
    }
}

pub(super) fn describe(found: &Found) -> Value {
    json!({ "name": found.service.name, "in_bin": found.service.deleted_at.is_some() })
}

/// Moves a one-click service to the bin. Its containers stop and its data stays.
#[derive(Serialize, Deserialize)]
pub struct DeleteTemplateService {
    pub id: String,
}

register_action!(DeleteTemplateService);

#[async_trait]
impl Action for DeleteTemplateService {
    const NAME: &'static str = "templates.delete";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id, false).await?);
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        let warnings = vec!["It stops, and its addresses no longer answer.".to_owned()];
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        move_to(cx, tx, &self.id, Some(cx.clock.now_ms()), RestoreTemplateService::NAME).await
    }
}

/// Takes a one-click service out of the bin, with its data. It starts again.
#[derive(Serialize, Deserialize)]
pub struct RestoreTemplateService {
    pub id: String,
}

register_action!(RestoreTemplateService);

#[async_trait]
impl Action for RestoreTemplateService {
    const NAME: &'static str = "templates.restore";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, true).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(tx, &self.id, true).await?;
        if found.service.deleted_at.is_none() {
            return Err(Error::conflict("This service is not in the bin."));
        }
        if !found.place.is_active() {
            let message = "Its environment or project is in the bin. Restore that first.";
            return Err(Error::conflict(message));
        }
        let before = describe(&found);
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let done = move_to(cx, tx, &self.id, None, DeleteTemplateService::NAME).await?;
        let environment_id = find(tx, &self.id, false).await?.service.environment_id;
        limits::hold(tx, &environment_id, Some(&self.id)).await?;
        Ok(done)
    }
}

/// Changes the name of a one-click service. Its address stays.
#[derive(Serialize, Deserialize)]
pub struct RenameTemplateService {
    pub id: String,
    pub name: String,
}

register_action!(RenameTemplateService);

#[async_trait]
impl Action for RenameTemplateService {
    const NAME: &'static str = "templates.rename";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id, false).await?);
        let mut after = before.clone();
        after["name"] = json!(clean_name(&self.name)?);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find(tx, &self.id, false).await?.service;
        let args = json!({ "id": self.id, "name": service.name });
        let mut row = service.into_active_model();
        row.name = Set(clean_name(&self.name)?);
        row.update(&**tx).await?;
        let expects = describe(&find(tx, &self.id, false).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
