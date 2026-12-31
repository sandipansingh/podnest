//! Tries a place for backups, so that a wrong bucket or password does not show only at night.

use async_trait::async_trait;
use podnest_core::Result;
use podnest_db::{
    WriteTx,
    entities::jobs,
    kinds::{JobKind, JobState},
    queue::{self, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::stores::{find, target};
use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, register_action};

/// The name of the job's handler in `engine`.
pub const CHECK_STORE: &str = "backups.check_store";

/// Writes a small file there, reads it and removes it.
#[derive(Debug, Serialize, Deserialize)]
pub struct CheckStore {
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct StoreChecked {
    pub id: String,
    pub job_id: String,
}

register_action!(CheckStore);

#[async_trait]
impl Action for CheckStore {
    const NAME: &'static str = "backups.stores.check";
    const PERMISSION: &'static str = "backups.update";
    const RISK: Risk = Risk::Safe;
    type Output = StoreChecked;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target(&row))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let name = find(tx, &self.id).await?.name;
        Ok(Change { after: json!({ "checked": name }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(StoreChecked, Undo)> {
        // One at a time for everybody, because a place that does not answer must not take the room of
        // other checks. Whoever asks twice waits for the same answer.
        let open = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Check))
            .filter(jobs::Column::GroupKey.eq(CHECK_STORE))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .all(&**tx)
            .await?;
        let same = open.into_iter().find(|job| job.payload.0["store_id"] == *self.id);
        let job_id = match same {
            Some(job) => job.id,
            None => {
                let job = NewJob {
                    kind: JobKind::Check,
                    payload: json!({ "handler": CHECK_STORE, "store_id": self.id }),
                    server_id: LOCAL_SERVER.to_owned(),
                    group_key: Some(CHECK_STORE.to_owned()),
                    run_at_ms: cx.clock.now_ms(),
                };
                queue::enqueue(tx, job).await?
            }
        };
        let undo = Undo::Impossible { reason: "A check changes nothing.".to_owned() };
        Ok((StoreChecked { id: self.id.clone(), job_id }, undo))
    }
}
