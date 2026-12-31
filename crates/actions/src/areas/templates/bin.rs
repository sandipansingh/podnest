use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{WriteTx, kinds::ServiceKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::services::{Found, move_to},
    register_action,
};

pub(super) async fn find(tx: &WriteTx, id: &str, in_bin: bool) -> Result<Found> {
    let found =
        if in_bin { Found::find(&**tx, id).await } else { Found::find_active(&**tx, id).await }?;
    if found.service.kind == ServiceKind::Template {
        Ok(found)
    } else {
        Err(Error::not_found("one-click service"))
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
        move_to(cx, tx, &self.id, None, DeleteTemplateService::NAME).await
    }
}
