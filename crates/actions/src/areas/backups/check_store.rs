//! Tries a place for backups, so that a wrong bucket or password does not show only at night.

use std::collections::HashMap;

use async_trait::async_trait;
use podnest_core::{Result, created_at_ms};
use podnest_db::{
    WriteTx,
    entities::{backup_stores, backups, jobs},
    kinds::{BackupState, JobKind, JobState},
    queue::{self, NewJob},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::stores::{find, target};
use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, mark, register_action};

/// The name of the job's handler in `engine`.
pub const CHECK_STORE: &str = "backups.check_store";

/// Far more checks than anybody has places.
const LAST_CHECKS: u64 = 1000;

/// Queues a check of this place, and returns its job.
///
/// Only one runs at a time for everybody, because a place that does not answer must not take the room
/// of other checks. Whoever asks twice waits for the same answer.
pub async fn check_soon(cx: &Cx, tx: &WriteTx, store: &backup_stores::Model) -> Result<String> {
    let payload = json!({
        "handler": CHECK_STORE,
        "store_id": store.id,
        // The answer is only about these settings.
        "settings_mark": mark(&store.settings_sealed),
    });
    let open = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Check))
        .filter(jobs::Column::GroupKey.eq(CHECK_STORE))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&**tx)
        .await?;
    if let Some(same) = open.into_iter().find(|job| job.payload.0 == payload) {
        return Ok(same.id);
    }
    let job = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: LOCAL_SERVER.to_owned(),
        group_key: Some(CHECK_STORE.to_owned()),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await
}

/// What is wrong with the places that do not work, by their ID. That is what the last check said, if
/// the settings are still the same and no backup has worked since.
pub async fn store_problems(
    db: &impl ConnectionTrait,
    stores: &[backup_stores::Model],
) -> Result<HashMap<String, String>> {
    let checks = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(CHECK_STORE))
        .filter(jobs::Column::State.is_in([JobState::Done, JobState::Failed]))
        .order_by_desc(jobs::Column::Id)
        .limit(LAST_CHECKS)
        .all(db)
        .await?;
    let mut problems = HashMap::new();
    for store in stores {
        let mark = mark(&store.settings_sealed);
        let last = checks.iter().find(|job| job.payload.0["store_id"] == *store.id);
        let Some(last) = last
            .filter(|job| job.state == JobState::Failed && job.payload.0["settings_mark"] == *mark)
        else {
            continue;
        };
        let good = backups::Entity::find()
            .filter(backups::Column::StoreId.eq(&store.id))
            .filter(backups::Column::State.eq(BackupState::Done))
            .order_by_desc(backups::Column::Id)
            .one(db)
            .await?;
        if good.is_some_and(|good| created_at_ms(&good.id) > created_at_ms(&last.id)) {
            continue;
        }
        let reason = last.error.clone().unwrap_or_else(|| "It could not be checked.".to_owned());
        problems.insert(store.id.clone(), reason);
    }
    Ok(problems)
}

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
        let job_id = check_soon(cx, tx, &find(tx, &self.id).await?).await?;
        let undo = Undo::Impossible { reason: "A check changes nothing.".to_owned() };
        Ok((StoreChecked { id: self.id.clone(), job_id }, undo))
    }
}
