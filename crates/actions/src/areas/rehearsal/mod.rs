//! Tries the command before going live on a copy of the database first. Off by default.
//!
//! `engine` makes the copy and runs the command, see its `rehearsal`.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, settings},
    kinds::{JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::services::{AppSettings, Found},
    register_action,
};

/// The name of the job's handler in `engine`. Its payload is a [`RehearsalJob`].
pub const REHEARSE: &str = "rehearsal.run";
/// The kinds of databases that this was tried with.
pub const KINDS: [&str; 3] = ["postgres", "mysql", "mariadb"];

/// Each app that wants this has a row in `settings` with this and the ID of the service. The other
/// one holds the newest [`Rehearsal`]. `purge` removes both, because they end in the ID.
const ON: &str = "rehearsal:";
const LAST: &str = "rehearsal_last:";

/// One try on a copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rehearsal {
    pub deploy_id: String,
    pub deploy_number: i64,
    /// The service of the real database, and its name.
    pub database_id: String,
    pub database: String,
    /// The backup that the copy was made from.
    pub backup_id: String,
    pub state: RehearsalState,
    /// How long the command ran on the copy.
    pub took_ms: Option<i64>,
    /// Why it failed or was not possible. This can repeat what the command wrote, so it is only for
    /// the log and the reason of the deploy.
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RehearsalState {
    /// It waits or runs.
    Waiting,
    Passed,
    /// The command failed on the copy.
    Failed,
    /// It could not be tried, which says nothing about the command.
    Impossible,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RehearsalJob {
    pub handler: String,
    pub service_id: String,
    pub deploy_id: String,
    /// The name of the copy. While this job is open, nothing else removes it.
    pub trial: String,
    /// The backup. With this name nobody deletes it meanwhile. As `backup_id`, its own check would
    /// take this job for one of its tries.
    pub before_id: String,
}

fn group(service_id: &str) -> String {
    format!("rehearsal:{service_id}")
}

pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(read(db, ON, service_id).await?.is_some())
}

/// The newest one of an app.
pub async fn last(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Rehearsal>> {
    read(db, LAST, service_id).await?.map(serde_json::from_value).transpose().internal()
}

/// The state of the job that works on it: it waits for its turn, or runs. `None` if there is none.
pub async fn open_job(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<JobState>> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.one(db).await?.map(|job| job.state))
}

/// Only for `engine`, in the middle of a deploy that a person was allowed to start: has its command
/// tried on a copy, on the server of the database.
pub async fn rehearse_later(
    cx: &Cx,
    service_id: &str,
    server_id: &str,
    wanted: &Rehearsal,
) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    save(&tx, LAST, service_id, Some(json!(wanted))).await?;
    let job = RehearsalJob {
        handler: REHEARSE.to_owned(),
        service_id: service_id.to_owned(),
        deploy_id: wanted.deploy_id.clone(),
        trial: format!("{}-rehearsal", wanted.deploy_id),
        before_id: wanted.backup_id.clone(),
    };
    let job = NewJob {
        // In one line with the checks of backups, because each needs room for a whole database.
        kind: JobKind::Verify,
        payload: json!(job),
        server_id: server_id.to_owned(),
        group_key: Some(group(service_id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await
}

/// Only for `engine`: saves how it ended, unless another deploy has begun one since.
pub async fn end(cx: &Cx, service_id: &str, ended: &Rehearsal) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let now = last(&*tx, service_id).await?;
    if now.is_some_and(|now| now.deploy_id == ended.deploy_id) {
        save(&tx, LAST, service_id, Some(json!(ended))).await?;
    }
    tx.commit().await
}

/// Only for `engine`: the deploy was stopped, so nobody waits for the result any more.
pub async fn forget(cx: &Cx, service_id: &str, deploy_id: &str) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    if last(&*tx, service_id).await?.is_some_and(|now| now.deploy_id == deploy_id) {
        queue::cancel_waiting(&tx, &group(service_id)).await?;
        save(&tx, LAST, service_id, None).await?;
    }
    tx.commit().await
}

async fn read(db: &impl ConnectionTrait, key: &str, service_id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{key}{service_id}")))
        .one(db)
        .await?;
    Ok(row.and_then(|row| row.value).map(|value| value.0))
}

async fn save(tx: &WriteTx, key: &str, service_id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{key}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if let Some(value) = value {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(value))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct RehearsalSwitch {
    pub on: bool,
}

/// Has the command before going live of an app tried on a copy of its database first, or not any
/// more.
#[derive(Debug, Serialize, Deserialize)]
pub struct SetRehearsal {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetRehearsal);

fn shown(on: bool) -> Value {
    json!({ "rehearse_database_change": on })
}

#[async_trait]
impl Action for SetRehearsal {
    const NAME: &'static str = "rehearsal.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = RehearsalSwitch;

    /// Without it, a command that fails reaches the real database.
    fn risk(&self) -> Risk {
        if self.on { Self::RISK } else { Risk::Risky }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::conflict("Only an app has a command before going live."));
        }
        let mut warnings = Vec::new();
        if self.on && AppSettings::read(&service.settings.0)?.before_live_command.is_none() {
            warnings.push(
                "This app has no command before going live, so nothing is tried yet.".to_owned(),
            );
        }
        Ok(Change {
            before: shown(is_on(&**tx, &self.service_id).await?),
            after: shown(self.on),
            warnings,
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(RehearsalSwitch, Undo)> {
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "service_id": self.service_id,
                "on": is_on(&**tx, &self.service_id).await?,
            }),
            expects: shown(self.on),
        };
        save(tx, ON, &self.service_id, self.on.then(|| json!({}))).await?;
        Ok((RehearsalSwitch { on: self.on }, undo))
    }
}

#[cfg(test)]
mod tests;
