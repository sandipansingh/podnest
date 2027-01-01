//! What matters most stays on: when a server runs out of memory, the apps that somebody chose sleep
//! first. Off until somebody chooses it for an app, and only that app ever sleeps because of it.
//!
//! `podnest_engine::importance` decides when. Falling asleep and waking up is the same as in
//! [`app_sleep`].

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{app_sleep, gate::APPLY, services::Found},
    register_action,
};

/// Each app with a choice has a row in `settings` with this and the ID of the service.
const KEY: &str = "importance:";
/// Each server that has little memory now has one with this, if an app there has a choice.
const LOW: &str = "importance_low:";

/// When an app sleeps. One without any of these always stays on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SleepsWhenLow)]
pub enum Place {
    /// Before all others
    First,
    /// Only if that was not enough
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub place: Place,
    /// When the team last heard that it fell asleep, or 0.
    #[serde(default)]
    pub told_ms: i64,
}

/// Since when a server has little memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Low {
    pub since_ms: i64,
    /// The last look that found it so. After a longer break, the time starts again.
    pub seen_ms: i64,
}

/// The choices by service.
pub async fn all(db: &impl ConnectionTrait) -> Result<HashMap<String, Choice>> {
    read_all(db, KEY).await
}

pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Choice>> {
    let row =
        settings::Entity::find().filter(settings::Column::Key.eq(format!("{KEY}{service_id}")));
    let Some(value) = row.one(db).await?.and_then(|row| row.value) else { return Ok(None) };
    serde_json::from_value(value.0).internal().map(Some)
}

/// The servers that have little memory.
pub async fn all_low(db: &impl ConnectionTrait) -> Result<HashMap<String, Low>> {
    read_all(db, LOW).await
}

/// Only for `engine`.
pub async fn set_low(tx: &WriteTx, server_id: &str, low: Option<Low>) -> Result<()> {
    put(tx, LOW, server_id, low.map(|low| json!(low))).await
}

/// Only for `engine`, when a service was deleted for good.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    put(tx, KEY, service_id, None).await
}

/// Only for `engine`. Returns whether the team should hear about it: not if it just did.
pub async fn tell_again(
    tx: &WriteTx,
    service_id: &str,
    now_ms: i64,
    pause_ms: i64,
) -> Result<bool> {
    let Some(choice) = of(&**tx, service_id).await? else { return Ok(false) };
    if choice.told_ms != 0 && now_ms - choice.told_ms < pause_ms {
        return Ok(false);
    }
    put(tx, KEY, service_id, Some(json!(Choice { told_ms: now_ms, ..choice }))).await?;
    Ok(true)
}

async fn read_all<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    start: &str,
) -> Result<HashMap<String, T>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(start));
    let one = |row: settings::Model| {
        let id = row.key.strip_prefix(start)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    Ok(rows.all(db).await?.into_iter().filter_map(one).collect())
}

async fn put(tx: &WriteTx, start: &str, id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{start}{id}");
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

/// The apps with a choice.
pub async fn chosen(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    Ok(all(db).await?.into_keys().collect())
}

#[derive(Debug, Serialize)]
pub struct ImportanceState {
    pub place: Option<Place>,
}

/// Lets an app sleep when its server runs out of memory, or keeps it on.
#[derive(Serialize, Deserialize)]
pub struct SetImportance {
    pub service_id: String,
    /// Empty keeps it on.
    pub place: Option<Place>,
}

register_action!(SetImportance);

#[async_trait]
impl Action for SetImportance {
    const NAME: &'static str = "importance.set";
    const PERMISSION: &'static str = "services.update";
    // It can take the app offline until somebody visits it.
    const RISK: Risk = Risk::Risky;
    type Output = ImportanceState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let mut warnings = Vec::new();
        if self.place.is_some() {
            if let Some(why) = app_sleep::blocker(&**tx, &service).await? {
                return Err(Error::conflict(format!("This app cannot sleep. {why}")));
            }
            warnings.extend([
                "While it sleeps, it does nothing: no work in the background, and no answer to \
                 other apps that call it directly."
                    .to_owned(),
                "The next visitor wakes it up and waits until it has started, also if the server \
                 still has little memory."
                    .to_owned(),
            ]);
        }
        let before = of(&**tx, &service.id).await?.map(|choice| choice.place);
        Ok(Change {
            before: json!({ "place": before }),
            after: json!({ "place": self.place }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ImportanceState, Undo)> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let before = of(&**tx, &service.id).await?;
        let place = before.map(|choice| choice.place);
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "place": place }),
            expects: json!({ "place": self.place }),
        };
        if place != self.place {
            let told_ms = before.map_or(0, |choice| choice.told_ms);
            let choice = self.place.map(|place| json!(Choice { place, told_ms }));
            put(tx, KEY, &service.id, choice).await?;
            if place.is_some() != self.place.is_some() {
                // Caddy has to know how to wake it.
                let job = NewJob {
                    kind: JobKind::Update,
                    payload: json!({ "handler": APPLY, "service_id": service.id }),
                    server_id: LOCAL_SERVER.to_owned(),
                    group_key: None,
                    run_at_ms: cx.clock.now_ms(),
                };
                enqueue(tx, job).await?;
            }
            // One that may also sleep while nobody visits it stays asleep for that reason.
            if self.place.is_none() && app_sleep::of(&**tx, &service.id).await?.is_none() {
                app_sleep::stay_awake(cx, tx, &service).await?;
            }
        }
        Ok((ImportanceState { place: self.place }, undo))
    }
}

#[cfg(test)]
mod tests;
