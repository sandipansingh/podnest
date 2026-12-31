//! Going back from a version whose visitors get errors. Podnest does it by itself, if a person
//! switched that on for the app.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    queue::{self, JobKind, NewJob},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{find, switch_group};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{backups::refuse_while_going_back, teams::limits},
    register_action,
};

/// The name of the job's handler in `engine`.
pub const UNDO: &str = "undo";

/// Makes the version before live again. Automatic deploys go on, so the next one can bring the
/// repair. Nothing happens if another version is live by the time `engine` gets to it.
#[derive(Serialize, Deserialize)]
pub struct UndoDeploy {
    /// The one with the errors.
    pub deploy_id: String,
    /// The one before.
    pub back_to: String,
    /// What visitors got. For the record, and for the person who reads why.
    pub why: String,
}

register_action!(UndoDeploy);

#[async_trait]
impl Action for UndoDeploy {
    const NAME: &'static str = "deploys.undo";
    const PERMISSION: &'static str = "deploys.rollback";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (deploy, found) = find(tx, &self.deploy_id).await?;
        Ok(found.place.target("deploy", deploy.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (deploy, found) = find(tx, &self.deploy_id).await?;
        let (old, _) = find(tx, &self.back_to).await?;
        if old.service_id != deploy.service_id {
            return Err(Error::not_found("deploy"));
        }
        if found.service.live_deploy_id.as_ref() != Some(&deploy.id) {
            return Err(Error::conflict("This deploy is not live any more."));
        }
        if !super::can_open(&old) {
            return Err(Error::conflict("The version before is not on the server any more."));
        }
        refuse_while_going_back(&**tx, &deploy.service_id).await?;
        Ok(Change {
            before: json!({ "live_deploy_id": deploy.id, "number": deploy.number }),
            after: json!({ "live_deploy_id": old.id, "number": old.number, "why": self.why }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (old, found) = find(tx, &self.back_to).await?;
        limits::hold_version(tx, &found.service, &old).await?;
        let job = NewJob {
            kind: JobKind::Switch,
            // `deploy_id` is the one that will run, as in every job of this group.
            payload: json!({
                "handler": UNDO,
                "deploy_id": old.id,
                "instead_of": self.deploy_id,
                "why": self.why,
            }),
            server_id: found.service.server_id,
            group_key: Some(switch_group(&old.service_id)),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let reason = "Go to the newer deploy to make it live again.".to_owned();
        Ok((Ref { id: old.id }, Undo::Impossible { reason }))
    }
}
