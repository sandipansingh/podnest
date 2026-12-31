//! Keeps what services write to their logs for some days, also of versions that are gone. Off until
//! somebody switches it on. `engine` saves the lines and `web` searches in them.

mod files;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use self::files::{
    LONGEST_STATE, STATE, SavedLine, Segment, folder, folder_of, open_name, packed_name, segments,
};
use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{databases, services::Found},
    register_action,
};

pub const USUAL_DAYS: i64 = 7;
pub const MOST_DAYS: i64 = 30;
/// What the saved logs of one service may take on the disk. The oldest lines go first.
pub const MOST_BYTES: u64 = 100 * 1024 * 1024;
/// And those of all services together. The team with the most loses the oldest lines of its largest
/// service first.
pub const MOST_BYTES_TOGETHER: u64 = 1024 * 1024 * 1024;

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The name of the job's handler in `engine`, which deletes the files. The payload also holds the
/// `service_id`.
pub const CLEAR: &str = "old_logs.clear";

/// Each service where it was ever on has a row in `settings` with this and its ID. The bin deletes
/// it together with the service.
const KEY: &str = "old_logs:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keep {
    pub on: bool,
    /// How long lines stay. What was saved stays that long too when it is switched off.
    pub days: i64,
    /// Lines from before are not saved.
    pub since: i64,
    /// How often a person deleted everything. Files count only when `engine` did it as often, and
    /// not by the times in the lines: those come from the clock of the server where the app runs.
    #[serde(default)]
    pub clears: u64,
}

impl Default for Keep {
    fn default() -> Self {
        Self { on: false, days: USUAL_DAYS, since: 0, clears: 0 }
    }
}

impl Keep {
    /// The oldest line that may still be shown.
    pub fn oldest(&self, now_ms: i64) -> i64 {
        now_ms - self.days * DAY_MS
    }

    fn shown(&self) -> Value {
        json!({ "old_logs": self.on, "days": self.days })
    }
}

/// `None` where it was never on.
pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Keep>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    row.one(db).await?.map(read).transpose()
}

/// Every service where it was ever on, by its ID. `engine` asks this.
pub async fn all(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Keep>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?.into_iter();
    rows.filter_map(|row| Some((row.key.strip_prefix(KEY)?.to_owned(), row)))
        .map(|(id, row)| Ok((id, read(row)?)))
        .collect()
}

fn read(row: settings::Model) -> Result<Keep> {
    serde_json::from_value(row.value.unwrap_or_default().0).internal()
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

async fn save(tx: &WriteTx, service_id: &str, keep: Keep) -> Result<()> {
    let row = settings::Column::Key.eq(key(service_id));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(service_id)),
        value: Set(Some(Json(json!(keep)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Nobody may decide about a log that they may not read. A database's log can hold its data.
async fn needs(tx: &WriteTx, service_id: &str) -> Result<Vec<(String, Target)>> {
    let found = Found::find_active(&**tx, service_id).await?;
    let mut needs = vec![("logs.read".to_owned(), found.target())];
    if found.service.kind == ServiceKind::Database {
        needs.push(("databases.update".to_owned(), found.target()));
    }
    Ok(needs)
}

#[derive(Debug, Serialize)]
pub struct KeepState {
    pub on: bool,
    pub days: i64,
}

/// Switches it on or off for a service, and says for how many days lines stay.
#[derive(Serialize, Deserialize)]
pub struct SetOldLogs {
    pub service_id: String,
    pub on: bool,
    pub days: i64,
}

register_action!(SetOldLogs);

#[async_trait]
impl Action for SetOldLogs {
    const NAME: &'static str = "old_logs.set";
    const PERMISSION: &'static str = "services.update";
    // Fewer days delete lines, and off means that nobody can look later what happened.
    const RISK: Risk = Risk::Risky;
    type Output = KeepState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if !(1..=MOST_DAYS).contains(&self.days) {
            let message = format!("It has to be from 1 to {MOST_DAYS}.");
            return Err(Error::invalid("days", message));
        }
        if self.on
            && service.kind == ServiceKind::Database
            && databases::connection(&**tx, &service.id).await?.1.is_file
        {
            return Err(Error::conflict("This database is a file, so it writes no log."));
        }
        let before = of(&**tx, &service.id).await?.unwrap_or_default();
        let mut warnings = Vec::new();
        if self.on && !before.on {
            warnings.push(format!(
                "What {} writes to its log is saved on Podnest's server, also data of visitors if \
                 it writes any.",
                service.name
            ));
        }
        if self.days < before.days {
            warnings.push(format!("Lines older than {} are deleted.", days(self.days)));
        }
        let after = Keep { on: self.on, days: self.days, ..before };
        Ok(Change { before: before.shown(), after: after.shown(), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(KeepState, Undo)> {
        let known = of(&**tx, &self.service_id).await?;
        let before = known.unwrap_or_default();
        let mut keep = Keep { on: self.on, days: self.days, ..before };
        if self.on && !before.on {
            let service = Found::find_active(&**tx, &self.service_id).await?.service;
            // The first time, what Docker still has comes along. Not what was written while
            // somebody wanted it off, and not a database's: an earlier password may be in there,
            // and nobody knows it any more.
            let from_now = known.is_some() || service.kind == ServiceKind::Database;
            keep.since = if from_now { cx.clock.now_ms() } else { 0 };
        }
        save(tx, &self.service_id, keep).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "service_id": self.service_id, "on": before.on, "days": before.days,
            }),
            expects: keep.shown(),
        };
        Ok((KeepState { on: self.on, days: self.days }, undo))
    }
}

fn days(count: i64) -> String {
    if count == 1 { "a day".to_owned() } else { format!("{count} days") }
}

/// Deletes what was saved of a service until now. Also for a project that goes to another team.
pub(super) async fn clear(cx: &Cx, tx: &WriteTx, service_id: &str, before: Keep) -> Result<()> {
    let now = cx.clock.now_ms();
    // Nobody sees them from now on, however long `engine` needs for the files.
    save(tx, service_id, Keep { since: now, clears: before.clears + 1, ..before }).await?;
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": CLEAR, "service_id": service_id }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: now,
    };
    enqueue(tx, job).await?;
    Ok(())
}

/// Deletes all lines of a service that were saved until now.
#[derive(Serialize, Deserialize)]
pub struct ClearOldLogs {
    pub service_id: String,
}

register_action!(ClearOldLogs);

#[async_trait]
impl Action for ClearOldLogs {
    const NAME: &'static str = CLEAR;
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = KeepState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if of(&**tx, &service.id).await?.is_none() {
            return Err(Error::conflict("No older logs were saved."));
        }
        Ok(Change {
            before: json!({ "saved_lines": "all" }),
            after: json!({ "saved_lines": "none" }),
            warnings: vec![format!(
                "The older logs of {} are deleted for good. This cannot be undone.",
                service.name
            )],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(KeepState, Undo)> {
        let before = of(&**tx, &self.service_id).await?.unwrap_or_default();
        clear(cx, tx, &self.service_id, before).await?;
        let undo = Undo::Impossible { reason: "The lines are already deleted.".to_owned() };
        Ok((KeepState { on: before.on, days: before.days }, undo))
    }
}

#[cfg(test)]
mod tests;
