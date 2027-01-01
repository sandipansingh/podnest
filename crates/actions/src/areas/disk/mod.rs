//! How much disk space an app uses, and what happens when it reaches a size that a person chose.
//!
//! This is not a hard limit. On the disks that servers normally have (ext4), Docker cannot limit a
//! container or a volume, and newer versions ignore the option without a word. So `engine` measures
//! now and then, and an app can write more than the size in between. Never call it a limit where
//! people read it.
//!
//! It is in `settings` and not in `services.settings`, because it counts at once and does not belong
//! to a version.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, register_action};

/// The setting of an app that is measured, followed by the ID of its service.
const KEY: &str = "disk_watch:";
/// The same for what was measured last.
const MEASURED: &str = "disk_measured:";
pub const MB: u64 = 1024 * 1024;
/// 1 PB, far more than any disk, so that numbers cannot run over.
const MOST_MB: i64 = 1024 * 1024 * 1024;

/// What a person chose. The app is only measured while there is one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Watched {
    /// The team is told when the app uses this much, and shortly before. Empty only measures
    pub alert_mb: Option<i64>,
    /// Also stop the app then. Its data stays
    #[serde(default)]
    pub stop_app: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(flatten)]
    watched: Watched,
    /// `engine` measures soon after a change.
    changed_at: i64,
}

/// What `engine` found last. Sizes that could not be measured keep their old number.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Measured {
    /// When it was tried last, also without success.
    pub tried_at: i64,
    /// When the numbers are from. Empty before the first success.
    pub at: Option<i64>,
    pub took_ms: i64,
    /// What the app wrote into its containers, outside of all volumes.
    pub container_bytes: u64,
    /// By the ID of the volume.
    pub volumes: BTreeMap<String, u64>,
    /// Why the last try failed, in words for the team.
    pub problem: Option<String>,
    /// Podnest stopped the app, and nobody started it since.
    pub stopped: bool,
    /// Somebody started it again, so it is not stopped before this time.
    pub runs_until: Option<i64>,
}

impl Measured {
    pub fn total(&self) -> u64 {
        self.volumes.values().fold(self.container_bytes, |sum, bytes| sum.saturating_add(*bytes))
    }

    /// Without what was found. It says when the next count may start, also after somebody switched
    /// measuring off and on again.
    pub fn only_pace(&self) -> Self {
        Self { tried_at: self.tried_at, took_ms: self.took_ms, ..Self::default() }
    }
}

pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Watched>> {
    let saved: Option<Saved> = get(db, KEY, service_id).await?;
    Ok(saved.map(|saved| saved.watched))
}

pub async fn measured(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Measured>> {
    get(db, MEASURED, service_id).await
}

/// The copy of an app is measured too, with the same size. What was measured stays.
pub async fn copy(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let Some(watched) = of(&**tx, from).await? else { return Ok(()) };
    put(tx, KEY, to, json!(Saved { watched, changed_at: cx.clock.now_ms() })).await
}

/// Every app that is measured: the ID of its service, what a person chose, and when.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, Watched, i64)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut found = Vec::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(value)) = (row.key.strip_prefix(KEY), row.value) else { continue };
        let saved: Saved = serde_json::from_value(value.0).internal()?;
        found.push((id.to_owned(), saved.watched, saved.changed_at));
    }
    Ok(found)
}

/// Only for `engine`.
pub async fn save_measured(tx: &WriteTx, service_id: &str, found: &Measured) -> Result<()> {
    put(tx, MEASURED, service_id, json!(found)).await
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

async fn put(tx: &WriteTx, place: &str, id: &str, value: Value) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{place}{id}")),
        value: Set(Some(Json(value))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Measures the disk space of an app from now on, or no longer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchDisk {
    pub service_id: String,
    /// Empty stops measuring.
    pub watched: Option<Watched>,
}

register_action!(WatchDisk);

#[async_trait]
impl Action for WatchDisk {
    const NAME: &'static str = "disk.watch";
    const PERMISSION: &'static str = "services.update";
    /// It can take the app offline, or switch off what protects the server.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        if app.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only the disk space of apps is measured."));
        }
        let mut warnings = Vec::new();
        if let Some(watched) = self.watched {
            if watched.alert_mb.is_some_and(|size| !(1..=MOST_MB).contains(&size)) {
                let message = format!("The size must be between 1 and {MOST_MB} MB.");
                return Err(Error::invalid("alert_mb", message));
            }
            match watched.alert_mb {
                None if watched.stop_app => {
                    let message = "Choose the size at which Podnest stops the app.";
                    return Err(Error::invalid("alert_mb", message));
                }
                Some(size) if watched.stop_app => {
                    warnings.push(
                        "Podnest looks about every 10 minutes, so the app can write more than this \
                         before it is stopped. Its data stays."
                            .to_owned(),
                    );
                    let last = measured(&**tx, &self.service_id).await?;
                    if last.is_some_and(|last| last.total() >= size as u64 * MB) {
                        warnings.push(
                            "The app already uses this much, so it is stopped in the next minutes."
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            }
        }
        let before = json!(of(&**tx, &self.service_id).await?);
        Ok(Change { before, after: json!(self.watched), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let id = &self.service_id;
        let before = of(&**tx, id).await?;
        match self.watched {
            Some(watched) => {
                let saved = Saved { watched, changed_at: cx.clock.now_ms() };
                put(tx, KEY, id, json!(saved)).await?;
            }
            None => {
                settings::Entity::delete_many()
                    .filter(settings::Column::Key.eq(format!("{KEY}{id}")))
                    .exec(&**tx)
                    .await?;
                if let Some(last) = measured(&**tx, id).await? {
                    save_measured(tx, id, &last.only_pace()).await?;
                }
            }
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": id, "watched": before }),
            expects: json!(self.watched),
        };
        Ok((Ref { id: id.clone() }, undo))
    }
}
