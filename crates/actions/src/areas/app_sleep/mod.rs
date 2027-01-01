//! Apps that sleep while nobody visits. Off until somebody switches it on for an app.
//!
//! `podnest_engine::app_sleep` stops an app after a while without visitors. The next visitor wakes
//! it up: Caddy asks `web`, and `web` asks `engine` with [`wake`].

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{crons, deploys, jobs, services, settings},
    kinds::{JobState, ServiceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{
        deploys::{may_wake, switch_group},
        gate::APPLY,
        importance, ports,
        services::{Found, Reach, most_copies},
        spread::copies_of,
    },
    register_action,
};

/// The name of the job in `engine` that wakes an app. The payload also holds the `service_id`.
pub const WAKE: &str = "app_sleep.wake";
/// Less would stop an app while somebody still reads a page of it.
pub const LEAST_MINUTES: u32 = 5;
pub const MOST_MINUTES: u32 = 7 * 24 * 60;

/// Each app that may sleep has a row in `settings` with this and the ID of the service.
const KEY: &str = "app_sleep:";
/// Each app that sleeps now has one with this.
const ASLEEP: &str = "app_asleep:";

/// What was chosen for an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sleep {
    /// How long nobody has to visit.
    pub after_minutes: u32,
    /// The time without visitors counts from here at the earliest: when it was switched on, or when
    /// the app woke up.
    pub since_ms: i64,
}

/// The apps that may sleep.
pub async fn all(db: &impl ConnectionTrait) -> Result<HashMap<String, Sleep>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    let one = |row: settings::Model| {
        let id = row.key.strip_prefix(KEY)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    Ok(rows.into_iter().filter_map(one).collect())
}

/// The apps that Caddy must be able to wake: those above, and those that sleep when memory is low.
pub async fn wakeable(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let mut ids = importance::chosen(db).await?;
    ids.extend(all(db).await?.into_keys());
    Ok(ids)
}

pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Sleep>> {
    let Some(value) = get(db, KEY, service_id).await? else { return Ok(None) };
    serde_json::from_value(value).internal().map(Some)
}

/// The apps that sleep now. Their containers are stopped, and that is no fault: nobody may start
/// them again or send an alert because of it.
pub async fn asleep_apps(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(ASLEEP));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(ASLEEP)?.to_owned())).collect())
}

pub async fn is_asleep(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(get(db, ASLEEP, service_id).await?.is_some())
}

/// Only for `engine`, right before it stops an app that nobody visits, and for whatever makes a
/// version of an app run.
pub async fn set_asleep(tx: &WriteTx, service_id: &str, asleep: bool) -> Result<()> {
    put(tx, ASLEEP, service_id, asleep.then_some(Value::Bool(true))).await
}

/// Counts the time without visitors from now on, if the app may sleep.
pub async fn count_again(tx: &WriteTx, service_id: &str, now_ms: i64) -> Result<()> {
    let Some(sleep) = of(&**tx, service_id).await? else { return Ok(()) };
    put(tx, KEY, service_id, Some(json!(Sleep { since_ms: now_ms, ..sleep }))).await
}

/// For a service that is gone for good, so there is nobody to ask or to tell.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    put(tx, KEY, service_id, None).await?;
    set_asleep(tx, service_id, false).await
}

/// Why an app cannot sleep now. All of these need it to run without a visitor of its website.
pub async fn blocker(
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Option<&'static str>> {
    if service.kind != ServiceKind::App {
        return Ok(Some("Only apps can sleep."));
    }
    // Also one that is open by now, while its live version is still a worker.
    let live = match &service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await?,
        None => None,
    };
    if Reach::of(service) != Reach::Public || live.as_ref().is_some_and(Reach::opens_no_port) {
        return Ok(Some("Visitors cannot open it, so nothing could wake it up."));
    }
    // Fewer copies count from the next deploy, too.
    let several = |settings: &Json| most_copies(&settings.0) > 1;
    if several(&service.settings)
        || live.is_some_and(|live| several(&live.settings))
        || !copies_of(db, &service.id).await?.is_empty()
    {
        return Ok(Some("It runs as several copies, which are there for many visitors."));
    }
    if !ports::of(db, &service.id).await?.is_empty() {
        return Ok(Some(
            "It opens ports on the server, and Podnest does not see who comes in through those.",
        ));
    }
    let jobs = crons::Entity::find()
        .filter(crons::Column::ServiceId.eq(&service.id))
        .filter(crons::Column::Enabled.eq(true));
    if jobs.one(db).await?.is_some() {
        return Ok(Some("It has scheduled jobs, which need the app to run."));
    }
    Ok(None)
}

/// Asks `engine` to start an app that sleeps. Wake `engine` afterwards. It changes nothing that a
/// person set up, and any visitor may cause it, so it is no action.
pub async fn wake(cx: &Cx, service: &services::Model) -> Result<()> {
    // Everyone who waits asks again and again, so the first look takes no lock.
    if is_waking(cx.db.read(), &service.id).await? {
        return Ok(());
    }
    // Whoever waits asks again in a moment.
    if !may_wake(cx, cx.db.read(), service).await? {
        return Ok(());
    }
    let tx = Db::begin_write(&cx.db).await?;
    if is_waking(&*tx, &service.id).await?
        || !is_asleep(&*tx, &service.id).await?
        || !may_wake(cx, &*tx, service).await?
    {
        return Ok(());
    }
    wake_later(cx, &tx, service).await?;
    tx.commit().await
}

/// Whether an app is on its way to be awake.
pub async fn is_waking(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    Ok(open.iter().any(|job| job.payload.0["handler"] == WAKE))
}

/// Wakes an app that sleeps, because a person no longer wants it to.
pub(super) async fn stay_awake(cx: &Cx, tx: &WriteTx, service: &services::Model) -> Result<()> {
    if is_asleep(&**tx, &service.id).await? { wake_later(cx, tx, service).await } else { Ok(()) }
}

async fn wake_later(cx: &Cx, tx: &WriteTx, service: &services::Model) -> Result<()> {
    let job = NewJob {
        // Visitors cause these, so they never take the place of what a person asked for.
        kind: JobKind::Wake,
        payload: json!({ "handler": WAKE, "service_id": service.id }),
        server_id: service.server_id.clone(),
        // In line with the switches, so that it is not stopped while it starts.
        group_key: Some(switch_group(&service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(tx, job).await.map(drop)
}

async fn get(db: &impl ConnectionTrait, place: &str, id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    Ok(row.one(db).await?.and_then(|row| row.value).map(|value| value.0))
}

async fn put(tx: &WriteTx, place: &str, id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{place}{id}");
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
pub struct SleepState {
    pub after_minutes: Option<u32>,
}

/// Lets an app sleep after a time without visitors, or keeps it awake.
#[derive(Serialize, Deserialize)]
pub struct SetAppSleep {
    pub service_id: String,
    /// Empty keeps it awake.
    pub after_minutes: Option<u32>,
}

register_action!(SetAppSleep);

#[async_trait]
impl Action for SetAppSleep {
    const NAME: &'static str = "app_sleep.set";
    const PERMISSION: &'static str = "services.update";
    // It takes the app offline between visits.
    const RISK: Risk = Risk::Risky;
    type Output = SleepState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let mut warnings = Vec::new();
        if let Some(minutes) = self.after_minutes {
            if !(LEAST_MINUTES..=MOST_MINUTES).contains(&minutes) {
                let message = format!("It has to be from {LEAST_MINUTES} to {MOST_MINUTES}.");
                return Err(Error::invalid("after_minutes", message));
            }
            if let Some(why) = blocker(&**tx, &service).await? {
                return Err(Error::conflict(format!("This app cannot sleep. {why}")));
            }
            warnings.extend([
                "While it sleeps, it does nothing: no work in the background, and no answer to \
                 other apps that call it directly."
                    .to_owned(),
                "The first visitor after a break waits until it has started.".to_owned(),
            ]);
        }
        let before = of(&**tx, &service.id).await?.map(|sleep| sleep.after_minutes);
        Ok(Change {
            before: json!({ "after_minutes": before }),
            after: json!({ "after_minutes": self.after_minutes }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(SleepState, Undo)> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let before = of(&**tx, &service.id).await?.map(|sleep| sleep.after_minutes);
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "after_minutes": before }),
            expects: json!({ "after_minutes": self.after_minutes }),
        };
        if before != self.after_minutes {
            let since_ms = cx.clock.now_ms();
            let sleep = self.after_minutes.map(|after_minutes| Sleep { after_minutes, since_ms });
            put(tx, KEY, &service.id, sleep.map(|sleep| json!(sleep))).await?;
            if before.is_some() != self.after_minutes.is_some() {
                let job = NewJob {
                    kind: JobKind::Update,
                    payload: json!({ "handler": APPLY, "service_id": service.id }),
                    server_id: LOCAL_SERVER.to_owned(),
                    group_key: None,
                    run_at_ms: cx.clock.now_ms(),
                };
                enqueue(tx, job).await?;
            }
            if sleep.is_none() {
                stay_awake(cx, tx, &service).await?;
            }
        }
        Ok((SleepState { after_minutes: self.after_minutes }, undo))
    }
}

#[cfg(test)]
mod tests;
