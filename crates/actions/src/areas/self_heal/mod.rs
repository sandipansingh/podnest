//! Apps that Podnest restarts when they run but no longer answer. Off until somebody switches it on
//! for an app.
//!
//! `podnest_engine::self_heal` asks the apps and decides. What it must not forget is saved here, so
//! that a restart of Podnest never makes it start counting anew.

use std::collections::{BTreeMap, HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, services, settings},
    kinds::{JobState, ServiceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        backups::refuse_while_going_back,
        deploys::{is_stopped, switch_group},
        services::{Found, Reach},
    },
    register_action,
};

/// The name of the job's handler in `engine`. The payload also holds the `service_id`, the
/// `deploy_id` and the names of the `containers`.
pub const RESTART: &str = "self_heal.restart";

/// If so many restarts in a row do not help, another one will not either.
pub const IN_A_ROW: u32 = 3;
pub const IN_AN_HOUR: usize = 3;
pub const IN_A_DAY: usize = 10;
const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Each app where it is on has a row in `settings` with this and the ID of the service.
const KEY: &str = "self_heal:";
/// What was seen of such an app.
const SEEN: &str = "self_heal_seen:";

/// The apps where it is on.
pub async fn all_on(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

/// Why it does nothing for an app.
pub fn blocker(service: &services::Model) -> Option<&'static str> {
    (Reach::of(service) == Reach::Nobody)
        .then_some("It opens no port, so Podnest cannot ask whether it still works.")
}

pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(get(db, KEY, service_id).await?.is_some())
}

/// Podnest also restarts the copy of an app. It starts counting anew.
pub async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    put(tx, KEY, to, get(&**tx, KEY, from).await?).await
}

/// What was seen of the live version of an app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub deploy_id: String,
    /// The containers that answered once. Only these can stop answering: one that never did may
    /// speak something else than HTTP, or nothing at all.
    pub answered: HashSet<String>,
    /// Those that do not answer now.
    pub silent: BTreeMap<String, Silent>,
    /// When Podnest restarted it, for the last day.
    pub restarts: Vec<i64>,
    /// How many of these came since it was well.
    pub in_a_row: u32,
    /// How many looks in a row found all of it well. Only counted after a restart.
    pub well: u32,
    /// Podnest leaves it alone until it answers again.
    pub gave_up: bool,
}

/// Since when a container does not answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Silent {
    /// Docker's ID. A container that was made again starts anew.
    pub container: String,
    pub since_ms: i64,
    pub last_ms: i64,
    pub times: u32,
}

impl Seen {
    pub fn new(deploy_id: &str) -> Self {
        Self { deploy_id: deploy_id.to_owned(), ..Default::default() }
    }

    /// Why it may not be restarted once more. The end of a sentence.
    pub fn enough(&self, now_ms: i64) -> Option<String> {
        let within = |ms: i64| self.restarts.iter().filter(|at| **at > now_ms - ms).count();
        if self.in_a_row >= IN_A_ROW {
            return Some(format!("{} restarts in a row did not help", self.in_a_row));
        }
        if within(HOUR_MS) >= IN_AN_HOUR {
            return Some(format!("it was restarted {IN_AN_HOUR} times within an hour"));
        }
        (within(DAY_MS) >= IN_A_DAY)
            .then(|| format!("it was restarted {IN_A_DAY} times within a day"))
    }

    fn restarted(&mut self, now_ms: i64) {
        self.restarts.retain(|at| *at > now_ms - DAY_MS);
        self.restarts.push(now_ms);
        self.in_a_row += 1;
        self.well = 0;
        self.silent.clear();
    }
}

pub async fn all_seen(db: &impl ConnectionTrait) -> Result<HashMap<String, Seen>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(SEEN));
    let one = |row: settings::Model| {
        let id = row.key.strip_prefix(SEEN)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    Ok(rows.all(db).await?.into_iter().filter_map(one).collect())
}

pub async fn seen(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Seen>> {
    let Some(value) = get(db, SEEN, service_id).await? else { return Ok(None) };
    serde_json::from_value(value).internal().map(Some)
}

/// Only for `engine`. Saves nothing and says no if what is there is not `before` any more: a look
/// takes a while, and what it saves must not take back the count of a restart.
pub async fn replace_seen(
    tx: &WriteTx,
    service_id: &str,
    before: Option<&Seen>,
    new: &Seen,
) -> Result<bool> {
    if seen(&**tx, service_id).await?.as_ref() != before {
        return Ok(false);
    }
    save_seen(tx, service_id, new).await?;
    Ok(true)
}

async fn save_seen(tx: &WriteTx, service_id: &str, seen: &Seen) -> Result<()> {
    put(tx, SEEN, service_id, Some(serde_json::to_value(seen).internal()?)).await
}

/// For a service that is gone for good, so there is nobody to ask or to tell.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    put(tx, KEY, service_id, None).await?;
    put(tx, SEEN, service_id, None).await
}

/// Whether a restart of this team waits or runs on the server. Each holds one of the few places that
/// new versions of all teams need to go live, so a team gets one of them at a time.
async fn is_restarting(db: &impl ConnectionTrait, server_id: &str, team_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Switch))
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    for job in open.all(db).await? {
        let payload = &job.payload.0;
        let Some(id) = payload["service_id"].as_str().filter(|_| payload["handler"] == RESTART)
        else {
            continue;
        };
        match Found::find(db, id).await {
            Ok(found) if found.place.project.team_id == team_id => return Ok(true),
            Ok(_) | Err(Error::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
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
pub struct HealState {
    pub on: bool,
}

/// Lets Podnest restart an app that no longer answers, or stops that.
#[derive(Serialize, Deserialize)]
pub struct SetSelfHeal {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetSelfHeal);

#[async_trait]
impl Action for SetSelfHeal {
    const NAME: &'static str = "self_heal.set";
    const PERMISSION: &'static str = "services.update";
    // On: a restart takes the app offline for a moment. Off: it takes away a protection.
    const RISK: Risk = Risk::Risky;
    type Output = HealState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::not_found("app"));
        }
        let mut warnings = Vec::new();
        if self.on {
            if let Some(why) = blocker(&service) {
                return Err(Error::conflict(why));
            }
            warnings.extend([
                "A restart ends what the app is doing, such as an upload or work in the background."
                    .to_owned(),
                format!(
                    "An app that is too busy to answer for some minutes is restarted too, at most \
                     {IN_AN_HOUR} times within an hour."
                ),
            ]);
        }
        Ok(Change {
            before: json!({ "on": is_on(&**tx, &service.id).await? }),
            after: json!({ "on": self.on }),
            warnings,
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(HealState, Undo)> {
        let before = is_on(&**tx, &self.service_id).await?;
        if before != self.on {
            // What was seen of it stays, or switching it off and on would allow more restarts.
            put(tx, KEY, &self.service_id, self.on.then(|| json!(true))).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: json!({ "on": self.on }),
        };
        Ok((HealState { on: self.on }, undo))
    }
}

/// Restarts the containers of an app that do not answer. `engine` asks for it, and this counts it,
/// so that there is no way around the limits.
#[derive(Serialize, Deserialize)]
pub struct HealApp {
    pub service_id: String,
    pub deploy_id: String,
    pub containers: Vec<String>,
}

register_action!(HealApp);

#[async_trait]
impl Action for HealApp {
    const NAME: &'static str = "self_heal.restart";
    const PERMISSION: &'static str = "services.restart";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, place } = Found::find_active(&**tx, &self.service_id).await?;
        if service.live_deploy_id.as_ref() != Some(&self.deploy_id) {
            return Err(Error::conflict("This deploy is not live any more."));
        }
        if !is_on(&**tx, &service.id).await? {
            return Err(Error::conflict("Podnest may not restart this app by itself."));
        }
        if is_stopped(&**tx, &service.id).await? {
            return Err(Error::conflict("This app is stopped."));
        }
        refuse_while_going_back(&**tx, &service.id).await?;
        let seen = seen(&**tx, &service.id).await?.filter(|seen| seen.deploy_id == self.deploy_id);
        // Also so that nobody else can name containers here.
        let known = |seen: &Seen| {
            !self.containers.is_empty()
                && self.containers.iter().all(|name| seen.silent.contains_key(name))
        };
        let Some(seen) = seen.filter(known) else {
            return Err(Error::conflict("This app answers."));
        };
        let now_ms = seen.silent.values().map(|silent| silent.last_ms).max().unwrap_or_default();
        if let Some(why) = seen.enough(now_ms) {
            return Err(Error::conflict(format!("Podnest leaves this app alone, because {why}.")));
        }
        if is_restarting(&**tx, &service.server_id, &place.project.team_id).await? {
            return Err(Error::conflict("Podnest restarts another app of this team first."));
        }
        let why = "It runs, but did not answer several times in a row.";
        Ok(Change { after: json!({ "why": why }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        let now_ms = cx.clock.now_ms();
        // Before the restart, so that it counts whatever happens then.
        if let Some(mut seen) = seen(&**tx, &service.id).await? {
            seen.restarted(now_ms);
            save_seen(tx, &service.id, &seen).await?;
        }
        let job = NewJob {
            kind: JobKind::Switch,
            payload: json!({
                "handler": RESTART,
                "service_id": service.id,
                "deploy_id": self.deploy_id,
                "containers": self.containers,
            }),
            server_id: service.server_id,
            group_key: Some(switch_group(&service.id)),
            run_at_ms: now_ms,
        };
        enqueue(tx, job).await?;
        let reason = "A restart cannot be undone.".to_owned();
        Ok((Ref { id: self.service_id.clone() }, Undo::Impossible { reason }))
    }
}

#[cfg(test)]
mod tests;
