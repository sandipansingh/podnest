//! When an app is deployed: never at some times of the week, or once at a chosen time.
//!
//! In a quiet time, [`CreateDeploy`] saves the deploy as always, but its job waits until the time is
//! over. [`start`] then checks everything again, because much can change in a weekend. Going back to
//! an earlier version never waits.

mod plan;
mod quiet;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{api_keys, deploys, jobs, settings},
    kinds::{DeployState, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Access, Action, Actor, ActorKind, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        deploys::{RUNNING, UPLOADED, deploy_group, renew},
        previews,
        services::Found,
        volumes::beside_folders,
    },
    register_action,
};

pub use plan::{PlanDeploy, Planned, RUN_PLAN, UnplanDeploy, planned, run_plan};
pub use quiet::{DeployTimes, Quiet, QuietTime};

/// The handler of the job of a deploy that waits. `engine` calls [`start`].
pub const START: &str = "deploy_times.start";

/// Each app with quiet times has a row in `settings` with this and the ID of the service.
const KEY: &str = "deploy_times:";

async fn read<T: DeserializeOwned>(db: &impl ConnectionTrait, key: String) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    row.and_then(|row| row.value)
        .map(|value| serde_json::from_value(value.0))
        .transpose()
        .internal()
}

async fn write(tx: &WriteTx, key: String, value: Option<Value>) -> Result<()> {
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&*key)).exec(&**tx).await?;
    if let Some(value) = value {
        let row = settings::ActiveModel {
            id: Set(podnest_core::new_id("set")),
            key: Set(key),
            value: Set(Some(Json(value))),
            ..Default::default()
        };
        settings::Entity::insert(row).exec_without_returning(&**tx).await?;
    }
    Ok(())
}

/// When this app is not deployed. `None` if that is never.
pub async fn times(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<DeployTimes>> {
    read(db, format!("{KEY}{service_id}")).await
}

/// The copy of an app is not deployed at these times either. A deploy that waits stays where it is.
pub async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let times: Option<Value> = read(&**tx, format!("{KEY}{from}")).await?;
    write(tx, format!("{KEY}{to}"), times).await
}

async fn quiet(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Quiet>> {
    times(db, service_id).await?.map(|times| Quiet::parse(&times)).transpose()
}

/// When the next deploy of this app may start, if not now.
pub async fn opens_at(
    db: &impl ConnectionTrait,
    service_id: &str,
    now_ms: i64,
) -> Result<Option<i64>> {
    Ok(quiet(db, service_id).await?.and_then(|quiet| quiet.opens_at(now_ms)))
}

/// A deploy that waits for the end of a quiet time.
#[derive(Debug, PartialEq, Eq)]
pub struct Held {
    pub deploy_id: String,
    pub starts_at: i64,
}

pub async fn held(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Held>> {
    let job = held_job(db, service_id).await?;
    Ok(job.map(|job| Held {
        deploy_id: job.payload.0["deploy_id"].as_str().unwrap_or_default().to_owned(),
        starts_at: job.run_at,
    }))
}

async fn held_job(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<jobs::Model>> {
    let waiting = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(deploy_group(service_id)))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .all(db)
        .await?;
    // There is one at most, because a newer deploy replaces those that wait.
    Ok(waiting.into_iter().find(is_held))
}

/// Whether this is the job of a deploy that waits for the end of a quiet time.
pub fn is_held(job: &jobs::Model) -> bool {
    // One that a restart interrupted waits again, but it has begun.
    job.state == JobState::Waiting
        && job.tries == 0
        && job.payload.0["handler"] == START
        && job.payload.0["at_any_time"] != true
}

/// Whether a version is being made. One that waits for the end of a quiet time does not count,
/// because that can take days.
pub async fn is_deploying(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let running = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::State.is_in(RUNNING))
        .all(db)
        .await?;
    if running.is_empty() {
        return Ok(false);
    }
    let held = held(db, service_id).await?.map(|held| held.deploy_id);
    Ok(running.iter().any(|deploy| Some(&deploy.id) != held.as_ref()))
}

/// For what cannot go on before every deploy of the app is over. `message` is for one that runs.
pub(crate) async fn refuse_any_deploy(
    db: &impl ConnectionTrait,
    service_id: &str,
    message: &str,
) -> Result<()> {
    if is_deploying(db, service_id).await? {
        return Err(Error::conflict(message));
    }
    if held(db, service_id).await?.is_some() {
        return Err(Error::conflict(
            "A deploy of this app waits for its time. Stop it or start it now, then try again.",
        ));
    }
    Ok(())
}

/// Called when an app moved to another server. A deploy that waits starts there.
pub async fn take_along(tx: &WriteTx, service_id: &str, server_id: &str) -> Result<()> {
    if let Some(job) = held_job(&**tx, service_id).await? {
        let mut job = job.into_active_model();
        job.server_id = Set(server_id.to_owned());
        job.update(&**tx).await?;
    }
    Ok(())
}

/// Saves the job of a new deploy for later if this is a quiet time. Otherwise it changes nothing.
pub(super) async fn hold(cx: &Cx, tx: &WriteTx, found: &Found, payload: &Value) -> Result<bool> {
    let Some(quiet) = quiet(&**tx, &found.service.id).await? else { return Ok(false) };
    let Some(at) = quiet.opens_at(cx.clock.now_ms()) else { return Ok(false) };
    let mut payload = payload.clone();
    payload["handler"] = START.into();
    let deploy_id = payload["deploy_id"].as_str().unwrap_or_default().to_owned();
    let job = NewJob {
        kind: JobKind::Deploy,
        payload,
        server_id: found.service.server_id.clone(),
        group_key: Some(deploy_group(&found.service.id)),
        run_at_ms: at,
    };
    queue::enqueue(tx, job).await?;
    explain(tx, &deploy_id, Some(waits_until(&quiet, at))).await?;
    Ok(true)
}

fn waits_until(quiet: &Quiet, at: i64) -> String {
    format!("This app is not deployed at this time. It starts on {}.", quiet.in_words(at))
}

async fn explain(tx: &WriteTx, deploy_id: &str, reason: Option<String>) -> Result<()> {
    let row = deploys::ActiveModel {
        id: Set(deploy_id.to_owned()),
        reason: Set(reason),
        ..Default::default()
    };
    row.update(&**tx).await?;
    Ok(())
}

/// Moves a deploy that waits to the time that is right now.
async fn move_held(cx: &Cx, tx: &WriteTx, service_id: &str) -> Result<()> {
    let Some(job) = held_job(&**tx, service_id).await? else { return Ok(()) };
    let now = cx.clock.now_ms();
    let quiet = quiet(&**tx, service_id).await?;
    let opens = quiet.as_ref().and_then(|quiet| Some((quiet, quiet.opens_at(now)?)));
    let deploy_id = job.payload.0["deploy_id"].as_str().unwrap_or_default().to_owned();
    explain(tx, &deploy_id, opens.map(|(quiet, at)| waits_until(quiet, at))).await?;
    let mut job = job.into_active_model();
    job.run_at = Set(opens.map_or(now, |(_, at)| at));
    job.update(&**tx).await?;
    Ok(())
}

/// Called when the wait of a deploy is over. `false` if it does not start now: the times were
/// changed, or whoever asked for it may not deploy any more.
///
/// One that starts gets the env vars and settings of now. Someone may have taken a password out of
/// them, and nobody expects the old ones to come back.
pub async fn start(cx: &Cx, deploy_id: &str, at_any_time: bool) -> Result<bool> {
    let tx = cx.db.begin_write().await?;
    let row = deploys::Entity::find_by_id(deploy_id).one(&*tx).await?;
    // One that was interrupted goes on, and one that is over says so itself.
    let Some(row) = row.filter(|row| row.state == DeployState::Queued && row.tries == 0) else {
        return Ok(true);
    };
    let found = match Found::find_active(&*tx, &row.service_id).await {
        Ok(found) => found,
        // It fails with the right message.
        Err(Error::NotFound { .. }) => return Ok(true),
        Err(error) => return Err(error),
    };
    // Its first job still says how it was asked for.
    let again = json!({ "deploy_id": deploy_id });
    if !at_any_time && hold(cx, &tx, &found, &again).await? {
        tx.commit().await?;
        return Ok(false);
    }
    if let Err(error) = may_start(cx, &tx, &found, &row).await {
        if matches!(error, Error::Internal(_)) {
            return Err(error);
        }
        let mut row = row.into_active_model();
        row.state = Set(DeployState::Canceled);
        row.reason = Set(Some(error.public_message()));
        row.update(&*tx).await?;
        tx.commit().await?;
        return Ok(false);
    }
    renew(cx, &tx, &found, row).await?;
    tx.commit().await?;
    Ok(true)
}

/// What was checked when it was asked for. Pushes and deploy hooks have no person.
async fn may_start(cx: &Cx, tx: &WriteTx, found: &Found, row: &deploys::Model) -> Result<()> {
    previews::check_commit(&**tx, &found.service.id, row.commit_sha.as_deref()).await?;
    let Some(id) = &row.actor_id else { return Ok(()) };
    let access = Access::load(&**tx, &actor(&**tx, id).await?, cx.clock.now_ms()).await?;
    let mut needs = vec![("deploys.create".to_owned(), found.target())];
    if row.commit_message.as_deref() == Some(UPLOADED) {
        needs.extend(beside_folders(tx, &found.service.id).await?);
    }
    if needs.iter().all(|(permission, target)| access.allows(permission, target)) {
        return Ok(());
    }
    Err(Error::conflict("Whoever asked for this deploy may not deploy this app any more."))
}

/// The one with this ID. What an AI asked for was approved before, so it counts as a usual key.
async fn actor(db: &impl ConnectionTrait, id: &str) -> Result<Actor> {
    let is_key = api_keys::Entity::find_by_id(id).one(db).await?.is_some();
    let kind = if is_key { ActorKind::ApiKey } else { ActorKind::Person };
    Ok(Actor { kind, id: id.to_owned(), ip: None })
}

async fn deployable(tx: &WriteTx, service_id: &str) -> Result<Found> {
    let found = Found::find_active(&**tx, service_id).await?;
    if !matches!(found.service.kind, ServiceKind::App | ServiceKind::Compose) {
        return Err(Error::conflict("Only apps and Compose projects are deployed."));
    }
    Ok(found)
}

/// Sets the times without deploys, or takes them all away. A deploy that waits follows them.
#[derive(Serialize, Deserialize)]
pub struct SetDeployTimes {
    pub service_id: String,
    pub times: Option<DeployTimes>,
}

register_action!(SetDeployTimes);

#[async_trait]
impl Action for SetDeployTimes {
    const NAME: &'static str = "deploy_times.set";
    const PERMISSION: &'static str = "services.update";
    /// Somebody chose the times so that nothing breaks then.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        deployable(tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        if let Some(times) = &self.times {
            let quiet = Quiet::parse(times)?;
            let planned = planned(&**tx, &self.service_id).await?;
            if planned.is_some_and(|planned| quiet.opens_at(planned.at).is_some()) {
                warnings.push("The planned deploy would wait until these times are over.".into());
            }
        }
        Ok(Change {
            before: json!({ "deploy_times": times(&**tx, &self.service_id).await? }),
            after: json!({ "deploy_times": self.times }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = times(&**tx, &self.service_id).await?;
        let new = self.times.as_ref().map(serde_json::to_value).transpose().internal()?;
        write(tx, format!("{KEY}{}", self.service_id), new).await?;
        move_held(cx, tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "times": before }),
            expects: json!({ "deploy_times": self.times }),
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Starts a deploy that waits, although this is a time without deploys.
#[derive(Serialize, Deserialize)]
pub struct StartNow {
    pub service_id: String,
    /// So that it cannot be another one than the person saw.
    pub deploy_id: String,
}

register_action!(StartNow);

#[async_trait]
impl Action for StartNow {
    const NAME: &'static str = "deploy_times.start_now";
    /// It sets the times aside, so it needs what changing them needs.
    const PERMISSION: &'static str = SetDeployTimes::PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok(found.place.target("deploy", &self.deploy_id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = Found::find_active(&**tx, &self.service_id).await?.target();
        Ok(vec![("deploys.create".to_owned(), target)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let held = held(&**tx, &self.service_id).await?;
        let held = held.filter(|held| held.deploy_id == self.deploy_id);
        let held = held.ok_or_else(|| Error::conflict("This deploy does not wait any more."))?;
        Ok(Change {
            before: json!({ "starts_at": held.starts_at }),
            after: json!({ "starts_at": "now" }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        if let Some(job) = held_job(&**tx, &self.service_id).await? {
            let mut payload = job.payload.0.clone();
            payload["at_any_time"] = true.into();
            let mut job = job.into_active_model();
            job.run_at = Set(cx.clock.now_ms());
            job.payload = Set(Json(payload));
            job.update(&**tx).await?;
            explain(tx, &self.deploy_id, None).await?;
        }
        let reason = "A deploy cannot be taken back. Go back to an earlier one instead.".to_owned();
        Ok((Ref { id: self.deploy_id.clone() }, Undo::Impossible { reason }))
    }
}

#[cfg(test)]
mod tests;
