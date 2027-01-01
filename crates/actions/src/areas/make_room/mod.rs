//! Keeps the disks of the servers free: how many earlier versions of an app stay, and whether
//! Podnest makes room by itself when a disk fills up.
//!
//! `engine` does the work. It never touches a volume, or an image or container that Podnest did not
//! make. `versions` says which versions must stay whatever a person chose.

#[cfg(test)]
mod tests;
mod versions;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, servers, settings},
    kinds::{JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use utoipa::ToSchema;

pub use self::versions::{
    RemoveVersions, Version, earlier, is_from_git, left_over, remove, spare, whole,
};
use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{services::Found, system},
    register_action,
};

/// The name of the job in `engine` that makes room on its server. `by_person` is in the payload.
pub const HANDLER: &str = "make_room";
/// The one that removes the versions above the number. The payload can have a `service_id`.
pub const TRIM: &str = "make_room.trim";
/// The event of the messages.
pub const EVENT: &str = "disk.cleaned";

/// So that a wrong number can be undone before anything is gone.
pub const TRIM_AFTER_MS: i64 = 10 * 60 * 1000;

/// The rules of the install are in `settings` with this name.
const RULES: &str = "make_room";
/// The number of one service, followed by its ID.
const KEPT: &str = "versions_kept:";
/// The last cleaning of a server, followed by its ID.
const LAST: &str = "make_room_last:";

/// The one before the live version always stays, so there is no 0.
const LEAST_KEPT: u32 = 1;
const MOST_KEPT: u32 = 50;
const LEAST_PERCENT: u8 = 50;
const MOST_PERCENT: u8 = 95;

/// The rules of the whole install.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// How many earlier versions of each app stay besides the live one, from 1 to 50
    pub kept: u32,
    /// Whether Podnest makes room by itself when a disk is this full
    pub automatic: bool,
    /// From 50 to 95
    pub percent: u8,
}

impl Default for Rules {
    fn default() -> Self {
        Self { kept: 10, automatic: true, percent: 85 }
    }
}

/// How the last cleaning of a server ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LastCleaning {
    pub at: i64,
    pub freed_bytes: u64,
    /// How many earlier versions of apps were removed
    pub versions: u32,
    /// How full the disk was afterwards. Empty if it could not be read
    pub used_percent: Option<u8>,
    /// What did not work, in words for people
    pub problem: Option<String>,
}

pub async fn rules(db: &impl ConnectionTrait) -> Result<Rules> {
    Ok(get(db, RULES.to_owned()).await?.unwrap_or_default())
}

/// What a person chose for this service. Empty means that the number of the install counts.
pub async fn own_number(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<u32>> {
    get(db, format!("{KEPT}{service_id}")).await
}

/// How many earlier versions of a service stay.
pub async fn kept(db: &impl ConnectionTrait, service_id: &str, kind: ServiceKind) -> Result<usize> {
    if kind == ServiceKind::Template {
        // Nobody can go back to one, because its data may be newer. Only an update does.
        return Ok(LEAST_KEPT as usize);
    }
    let number = match own_number(db, service_id).await? {
        Some(number) => number,
        None => rules(db).await?.kept,
    };
    Ok(number.max(LEAST_KEPT) as usize)
}

pub async fn last(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<LastCleaning>> {
    get(db, format!("{LAST}{server_id}")).await
}

/// Only for `engine`.
pub async fn save_last(tx: &WriteTx, server_id: &str, last: &LastCleaning) -> Result<()> {
    put(tx, format!("{LAST}{server_id}"), last).await
}

/// Whether a cleaning of this server waits or runs.
pub async fn is_busy(db: &impl ConnectionTrait, server_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group(server_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.count(db).await? > 0)
}

fn group(server_id: &str) -> String {
    format!("{HANDLER}:{server_id}")
}

/// Orders a cleaning of a server. It can take long, so it is of the kind with many places: changes that
/// a person waits for must not stand behind it.
pub async fn order(tx: &WriteTx, server_id: &str, by_person: bool, now_ms: i64) -> Result<String> {
    let job = NewJob {
        kind: JobKind::Cron,
        payload: json!({ "handler": HANDLER, "by_person": by_person }),
        server_id: server_id.to_owned(),
        group_key: Some(group(server_id)),
        run_at_ms: now_ms,
    };
    queue::enqueue(tx, job).await
}

/// Orders the removal of the versions above the number, for one app or for all.
///
/// Scheduled jobs of everybody use the same places on a server. So the work for one app waits on the
/// server of that app, and each team has one place at a time.
async fn trim_later(cx: &Cx, tx: &WriteTx, service_id: Option<&str>) -> Result<()> {
    let (server_id, line) = match service_id {
        Some(id) => {
            let found = Found::find(&**tx, id).await?;
            (found.service.server_id, found.place.project.team_id)
        }
        None => (LOCAL_SERVER.to_owned(), "all".to_owned()),
    };
    let job = NewJob {
        kind: JobKind::Cron,
        payload: json!({ "handler": TRIM, "service_id": service_id }),
        server_id,
        group_key: Some(format!("{TRIM}:{line}")),
        run_at_ms: cx.clock.now_ms() + TRIM_AFTER_MS,
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

async fn get<T: DeserializeOwned>(db: &impl ConnectionTrait, key: String) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    let value = row.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

async fn put(tx: &WriteTx, key: String, value: &impl Serialize) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(json!(value)))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

fn check_number(number: u32) -> Result<()> {
    if (LEAST_KEPT..=MOST_KEPT).contains(&number) {
        return Ok(());
    }
    let message = format!("It has to be from {LEAST_KEPT} to {MOST_KEPT}.");
    Err(Error::invalid("kept", message))
}

fn fewer(number: u32) -> String {
    let them = if number == 1 { "version".to_owned() } else { format!("{number} versions") };
    format!(
        "In 10 minutes, Podnest deletes the versions that are older than the last {them} before \
         the live one. Nobody can go back to them then."
    )
}

/// Changes the rules of the install.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetRules {
    pub rules: Rules,
}

register_action!(SetRules);

#[async_trait]
impl Action for SetRules {
    const NAME: &'static str = "make_room.set";
    const PERMISSION: &'static str = "settings.update";
    /// It decides which versions are deleted, and whether something protects the disks.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        system::target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let new = self.rules;
        check_number(new.kept)?;
        if !(LEAST_PERCENT..=MOST_PERCENT).contains(&new.percent) {
            let message = format!("It has to be from {LEAST_PERCENT} to {MOST_PERCENT}.");
            return Err(Error::invalid("percent", message));
        }
        let before = rules(&**tx).await?;
        let mut warnings = Vec::new();
        if new.kept < before.kept {
            warnings.push(fewer(new.kept));
        }
        if before.automatic && !new.automatic {
            warnings.push(
                "Nothing makes room by itself any more. A full disk stops builds, and can stop \
                 databases."
                    .to_owned(),
            );
        }
        Ok(Change { before: json!(before), after: json!(new), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = rules(&**tx).await?;
        put(tx, RULES.to_owned(), &self.rules).await?;
        if self.rules.kept < before.kept {
            trim_later(cx, tx, None).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "rules": before }),
            expects: json!(self.rules),
        };
        Ok((Ref { id: RULES.to_owned() }, undo))
    }
}

/// Chooses how many earlier versions of one app stay.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeepVersions {
    pub service_id: String,
    /// Empty takes the number of the install.
    pub kept: Option<u32>,
}

register_action!(KeepVersions);

#[async_trait]
impl Action for KeepVersions {
    const NAME: &'static str = "versions.keep";
    const PERMISSION: &'static str = "services.update";
    /// Fewer deletes versions.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if !matches!(service.kind, ServiceKind::App | ServiceKind::Compose) {
            return Err(Error::conflict("Nobody can go back to an earlier version of this."));
        }
        if let Some(number) = self.kept {
            check_number(number)?;
        }
        let before = own_number(&**tx, &service.id).await?;
        let usual = rules(&**tx).await?.kept;
        let new = self.kept.unwrap_or(usual);
        let warnings = if new < before.unwrap_or(usual) { vec![fewer(new)] } else { Vec::new() };
        Ok(Change {
            before: json!({ "kept": before }),
            after: json!({ "kept": self.kept }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let id = &self.service_id;
        let before = own_number(&**tx, id).await?;
        let key = format!("{KEPT}{id}");
        match self.kept {
            Some(number) => put(tx, key, &number).await?,
            None => {
                let row = settings::Column::Key.eq(key);
                settings::Entity::delete_many().filter(row).exec(&**tx).await?;
            }
        }
        let usual = rules(&**tx).await?.kept;
        if self.kept.unwrap_or(usual) < before.unwrap_or(usual) {
            trim_later(cx, tx, Some(id)).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": id, "kept": before }),
            expects: json!({ "kept": self.kept }),
        };
        Ok((Ref { id: id.clone() }, undo))
    }
}

/// Makes room on a server now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MakeRoom {
    pub server_id: String,
}

register_action!(MakeRoom);

#[async_trait]
impl Action for MakeRoom {
    const NAME: &'static str = "make_room.now";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let server = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        server.ok_or_else(|| Error::not_found("server"))?;
        Ok(Target {
            kind: "server",
            id: Some(self.server_id.clone()),
            ..system::target(&**tx).await?
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if is_busy(&**tx, &self.server_id).await? {
            return Err(Error::conflict("Podnest is already making room on this server."));
        }
        let percent = rules(&**tx).await?.percent;
        Ok(Change {
            after: json!({ "make_room": true }),
            warnings: vec![
                "Podnest deletes the build cache and what failed deploys left behind. The next \
                 build of each app takes longer."
                    .to_owned(),
                format!(
                    "If the disk is still {percent}% full or more after that, the oldest versions \
                     of the apps go too, also those that cannot be built again from a commit. The \
                     live version of each app and the one before it stay."
                ),
            ],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let id = order(tx, &self.server_id, true, cx.clock.now_ms()).await?;
        let reason = "What was deleted can only be built again.".to_owned();
        Ok((Ref { id }, Undo::Impossible { reason }))
    }
}

/// The last cleanings, by the ID of the server.
pub async fn all_last(db: &impl ConnectionTrait) -> Result<BTreeMap<String, LastCleaning>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(LAST));
    let mut all = BTreeMap::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(value)) = (row.key.strip_prefix(LAST), row.value) else { continue };
        all.insert(id.to_owned(), serde_json::from_value(value.0).internal()?);
    }
    Ok(all)
}

/// Forgets a server that is gone. Only for `engine`.
pub async fn forget_server(tx: &WriteTx, server_id: &str) -> Result<()> {
    let row = settings::Column::Key.eq(format!("{LAST}{server_id}"));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    Ok(())
}
