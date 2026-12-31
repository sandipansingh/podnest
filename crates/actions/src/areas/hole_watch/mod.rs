//! Looks every night for new known holes in the apps that already run, and tells their team.
//!
//! It is off until somebody switches it on for a server. The scan itself is the one of
//! `server_safety`: `engine` runs it and saves here what it found in each app.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, settings},
    kinds::JobState,
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
    crons::Schedule,
    server_safety::{self, PERMISSION, ScannedApp, Severity, image_group},
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// The name of the job's handler in `engine`.
pub const HANDLER: &str = "hole_watch.check";
/// The event of the messages.
pub const EVENT: &str = "app.holes";

/// Where the switch of a server is in `settings`, followed by its ID. Missing while it is off.
const WATCH: &str = "hole_watch:";
/// The last check of a server.
const LAST: &str = "hole_watch_last:";
/// What was found in a service, followed by its ID. A copy of an app starts without it.
const FOUND: &str = "hole_watch_app:";

/// Which holes a team hears about. Always only those that a newer version closes: nobody can do
/// anything about the others yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TellAbout {
    Critical,
    /// Critical and high ones.
    High,
}

impl TellAbout {
    pub fn wants(self, severity: Severity) -> bool {
        match self {
            Self::Critical => severity == Severity::Critical,
            Self::High => severity <= Severity::High,
        }
    }
}

/// How a server is watched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub tell_about: TellAbout,
    /// From 0 to 23, in the time zone.
    pub hour: u8,
    /// Such as `Asia/Kolkata`.
    pub time_zone: String,
}

impl Watch {
    fn schedule(&self) -> Result<Schedule> {
        if self.hour > 23 {
            return Err(Error::invalid("hour", "Choose an hour from 0 to 23."));
        }
        Schedule::parse(&format!("0 {} * * *", self.hour), &self.time_zone)
    }

    /// When the check after one at this time is due, in milliseconds.
    pub fn after(&self, ms: i64) -> Result<Option<i64>> {
        Ok(self.schedule()?.after(ms))
    }
}

/// The last check of a server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastCheck {
    pub ordered_at: i64,
    pub ended_at: Option<i64>,
    /// Why some or all apps were not checked, for people.
    pub problem: Option<String>,
}

/// What the last check found in one service.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundHoles {
    pub at: i64,
    pub server_id: String,
    pub app: ScannedApp,
    /// The IDs of the holes that its team heard about and that are still there.
    pub told: Vec<String>,
}

pub async fn watch(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<Watch>> {
    get(db, WATCH, server_id).await
}

/// The servers that are watched, by their ID.
pub async fn watched(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Watch>> {
    all(db, WATCH).await
}

pub async fn last(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<LastCheck>> {
    get(db, LAST, server_id).await
}

pub async fn found(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<FoundHoles>> {
    get(db, FOUND, service_id).await
}

/// What was found in every service, by its ID. Some may be in the bin.
pub async fn all_found(db: &impl ConnectionTrait) -> Result<BTreeMap<String, FoundHoles>> {
    all(db, FOUND).await
}

/// Only for `engine`.
pub async fn save_last(tx: &WriteTx, server_id: &str, last: &LastCheck) -> Result<()> {
    put(tx, LAST, server_id, last).await
}

/// Only for `engine`.
pub async fn save_found(tx: &WriteTx, service_id: &str, found: &FoundHoles) -> Result<()> {
    put(tx, FOUND, service_id, found).await
}

/// Forgets a service that is gone. Only for `engine`.
pub async fn forget_service(tx: &WriteTx, service_id: &str) -> Result<()> {
    remove(tx, FOUND, service_id).await
}

/// Forgets a server that is gone, or that nobody watches any more.
pub async fn forget_server(tx: &WriteTx, server_id: &str) -> Result<()> {
    remove(tx, WATCH, server_id).await?;
    remove(tx, LAST, server_id).await
}

/// Whether a check or a scan of a server waits or runs. They share the scanner.
pub async fn is_busy(db: &impl ConnectionTrait, server_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(image_group(server_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.count(db).await? > 0)
}

/// Orders a check. The caller makes sure that the server is watched.
pub async fn order(tx: &WriteTx, server_id: &str, now: i64) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Check,
        payload: json!({ "handler": HANDLER }),
        server_id: server_id.to_owned(),
        // One after the other with the scans that a person starts.
        group_key: Some(image_group(server_id)),
        run_at_ms: now,
    };
    queue::enqueue(tx, job).await?;
    let before = last(&**tx, server_id).await?.unwrap_or_default();
    save_last(tx, server_id, &LastCheck { ordered_at: now, ..before }).await
}

/// Switches the nightly check of a server on, changes it, or switches it off.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetHoleWatch {
    pub server_id: String,
    /// `None` switches it off.
    pub watch: Option<Watch>,
}

register_action!(SetHoleWatch);

#[async_trait]
impl Action for SetHoleWatch {
    const NAME: &'static str = "hole_watch.set";
    /// The scan runs on the whole server, for the apps of all teams there.
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    /// Less watching is less protection, so an AI never does that alone.
    fn risk(&self) -> Risk {
        match &self.watch {
            Some(watch) if watch.tell_about == TellAbout::High => Self::RISK,
            _ => Risk::Risky,
        }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        server_safety::target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if let Some(watch) = &self.watch {
            watch.schedule()?;
        }
        let before = watch(&**tx, &self.server_id).await?;
        let mut warnings = Vec::new();
        if before.is_none() && self.watch.is_some() {
            warnings.push(
                "It checks the apps of all teams on this server, now and then every night. Each \
                 time it needs 5 GB of free disk for a while, and 512 MB of memory."
                    .to_owned(),
            );
        }
        Ok(Change { before: shown(&before), after: shown(&self.watch), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = watch(&**tx, &self.server_id).await?;
        match &self.watch {
            None => forget_server(tx, &self.server_id).await?,
            Some(new) => {
                put(tx, WATCH, &self.server_id, new).await?;
                if before.is_none() {
                    order(tx, &self.server_id, cx.clock.now_ms()).await?;
                }
            }
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "server_id": self.server_id, "watch": before }),
            expects: shown(&self.watch),
        };
        Ok((Ref { id: self.server_id.clone() }, undo))
    }
}

fn shown(watch: &Option<Watch>) -> Value {
    json!({ "hole_watch": watch })
}

/// Checks a watched server now, such as after an update.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckHoles {
    pub server_id: String,
}

register_action!(CheckHoles);

#[async_trait]
impl Action for CheckHoles {
    const NAME: &'static str = "hole_watch.check";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        server_safety::target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if watch(&**tx, &self.server_id).await?.is_none() {
            return Err(Error::conflict("Switch the nightly check of this server on first."));
        }
        if is_busy(&**tx, &self.server_id).await? {
            return Err(Error::conflict("This server is being checked already."));
        }
        Ok(Change { after: json!({ "check": "holes" }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        order(tx, &self.server_id, cx.clock.now_ms()).await?;
        let reason = "A check changes nothing that could be taken back.".to_owned();
        Ok((Ref { id: self.server_id.clone() }, Undo::Impossible { reason }))
    }
}

async fn get<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    place: &str,
    id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

async fn all<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    place: &str,
) -> Result<BTreeMap<String, T>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(place));
    let mut all = BTreeMap::new();
    for row in rows.all(db).await? {
        if let (Some(id), Some(value)) = (row.key.strip_prefix(place), row.value) {
            all.insert(id.to_owned(), serde_json::from_value(value.0).internal()?);
        }
    }
    Ok(all)
}

async fn put(tx: &WriteTx, place: &str, id: &str, value: &impl Serialize) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{place}{id}")),
        value: Set(Some(Json(serde_json::to_value(value).internal()?))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn remove(tx: &WriteTx, place: &str, id: &str) -> Result<()> {
    let row = settings::Column::Key.eq(format!("{place}{id}"));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    Ok(())
}
