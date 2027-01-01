//! Runs Compose projects: several containers that are one service.
//!
//! A version is a deploy. Its container names stay the same from version to version, so an update
//! works like `docker compose up`: only what changed is made again. Everything is built and
//! downloaded before the running version is touched, and it comes back if the new one does not
//! work. A page that keeps no data starts next to the one that runs, and visitors move over when
//! everything works, so they notice nothing.

mod database;
pub(crate) mod files;
mod missing;
mod plan;
mod prepare;
mod repair;
mod run;
mod sites;
mod state;
mod version;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use podnest_actions::areas::{
    compose::{StackSettings, count_live, count_version},
    deploys::{DeployEnv, holds, open_env},
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, volumes},
    kinds::{DeployState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    values::Json,
};
use serde_json::json;
use tokio::{
    sync::OwnedMutexGuard,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    build_servers::Turn,
    deploy::{
        advance, alert, find, log, stopped,
        switch::{self, Who},
        until, values,
    },
    host::Host,
    swarm,
};
use run::Beside;

pub(crate) use database::{ProjectDatabase, database};
pub(crate) use plan::{MADE_FROM, Planned, container_name, is_beside, plan};
pub(crate) use prepare::own_image;
pub use repair::repair;
pub(crate) use repair::repair_server;
pub(crate) use run::{Mode, about, containers, problem, remove, say};
pub(crate) use sites::{addresses, own_domains, wrong_page};
pub use state::routes;
pub(crate) use state::state as part_state;
pub(crate) use version::Version;

/// The label with the name of the service in the Compose file.
pub const COMPOSE: &str = "dev.podnest.compose";
/// Versions whose images are kept, besides the live one.
const IMAGES_KEPT: usize = 10;

type Locks = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
static LOCKS: LazyLock<Locks> = LazyLock::new(Mutex::default);

fn lock_of(service_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = LOCKS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(service_id.to_owned()).or_default().clone()
}

/// Held by whoever changes the containers of a project. Without it, repair would bring back the
/// live version in the middle of an update.
pub async fn lock(service_id: &str) -> OwnedMutexGuard<()> {
    lock_of(service_id).lock_owned().await
}

/// How long a job waits for others that work on the same service. A backup can hold it for an hour, and
/// only a few jobs run at once on a server, also those of other teams.
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

/// Like `lock`, for a job of its own that a person can order again.
pub(crate) async fn lock_soon(service_id: &str) -> Result<OwnedMutexGuard<()>> {
    timeout(LONGEST_WAIT, lock(service_id)).await.map_err(|_| {
        Error::conflict(
            "Podnest is still busy with this service after 5 minutes, such as copying its files for \
             a backup. Try again when that is done.",
        )
    })
}

pub(crate) fn try_lock(service_id: &str) -> Option<OwnedMutexGuard<()>> {
    lock_of(service_id).try_lock_owned().ok()
}

/// The part of a deploy that is different for a Compose project. `deploy::deploy` does the rest.
pub(crate) async fn steps(
    engine: &Engine,
    found: &Found,
    row: deploys::Model,
    env: &DeployEnv,
    on: Option<&str>,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<DeployState> {
    let prepared = prepare::prepare(engine, found, row, env, Turn::Job(on), log, stop).await?;
    // It waits for its turn on a build server.
    let Some(row) = prepared else { return Ok(DeployState::Building) };
    let result = go_live(engine, found, &row, log, stop).await;
    if result.is_err() {
        remove_images(engine, found, &row).await;
    }
    result.map(|()| DeployState::Ready)
}

async fn go_live(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<()> {
    let change = || row.clone().into_active_model();
    advance(engine, &row.id, DeployState::Starting, change()).await?;
    let mut version = Version::open(engine, found, row)?;
    let _lock = until(stop, lock_soon(&row.service_id)).await?;
    let now = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    if now.service.server_id != found.service.server_id {
        return Err(Error::conflict(
            "It moved to another server meanwhile. Please deploy it again.",
        ));
    }
    // Only one version can run at a time, so this is known before the live one is touched.
    if !may_go_live(engine, row).await? {
        if switch::finish(engine, row).await? {
            bring_back(engine, &row.service_id).await;
        }
        log.say("This version is ready, but was not started: automatic deploys are paused, or a newer version is live").await;
        return Ok(());
    }
    let was_stopped = is_stopped(engine, &row.service_id).await?;
    let end = version.end();
    let result = async {
        let update = run::apply(engine, found, &version, Mode::Update, end, Some(log));
        let beside = until(stop, update).await?;
        advance(engine, &row.id, DeployState::Checking, change()).await?;
        log.say("Waiting until everything works").await;
        let checked = until(stop, run::check(engine, found, &version, &beside, end));
        engine.checking.during(&row.id, checked).await?;
        save_doors(engine, found, &mut version, &beside).await?;
        Ok::<_, Error>((switch::finish(engine, row).await?, beside))
    }
    .await;
    if !matches!(result, Ok((true, _))) {
        log.say("Going back to the version that was live").await;
        bring_back(engine, &row.service_id).await;
    }
    let (live, beside) = result?;
    if live {
        now_live(engine, &row.service_id).await;
        if was_stopped {
            started(engine, &row.service_id).await?;
        }
        log.say("This version is live").await;
        take_over(engine, found, &beside).await;
        if let Err(error) = remove_old(engine, found).await {
            tracing::warn!("old images of {} stay for now: {error}", row.service_id);
        }
    } else {
        log.say("This version works, but is not live: automatic deploys were paused").await;
    }
    Ok(())
}

/// Saves how visitors reach the new containers, before they are led to them.
async fn save_doors(
    engine: &Engine,
    found: &Found,
    version: &mut Version,
    beside: &Beside,
) -> Result<()> {
    let doors = if version.settings.swarm {
        // The Swarm has one name for all copies.
        BTreeMap::new()
    } else {
        let host = engine.host(&found.service.server_id).await?;
        run::doors(&*host, found, version, beside).await?
    };
    if doors == version.settings.doors {
        return Ok(());
    }
    version.settings.doors = doors;
    let mut change = find(engine, &version.id).await?.into_active_model();
    change.settings = Set(Json(version.settings.to_json()));
    save(engine, change).await
}

/// The version is live already, so repair finishes this if it fails.
async fn take_over(engine: &Engine, found: &Found, beside: &Beside) {
    if let Err(error) = run::take_over(engine, found, beside).await {
        tracing::error!("the old containers of {} stay for now: {error}", found.service.id);
    }
}

async fn may_go_live(engine: &Engine, row: &deploys::Model) -> Result<bool> {
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    Ok(!holds(&found.service, row) && is_newer(engine, &found, row).await?)
}

async fn is_newer(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<bool> {
    let Some(live) = &found.service.live_deploy_id else { return Ok(true) };
    let live = deploys::Entity::find_by_id(live).one(engine.cx.db.read()).await?;
    Ok(live.is_none_or(|live| live.number < row.number))
}

async fn is_stopped(engine: &Engine, service_id: &str) -> Result<bool> {
    let service = Found::find(engine.cx.db.read(), service_id).await?.service;
    Ok(StackSettings::read(&service.settings.0)?.stopped)
}

/// A new version starts a project that a person had stopped.
async fn started(engine: &Engine, service_id: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let service = Found::find(&*tx, service_id).await?.service;
    let server = service.server_id.clone();
    let mut settings = service.settings.0.clone();
    settings["stopped"] = json!(false);
    let mut change = service.into_active_model();
    change.settings = Set(Json(settings));
    change.update(&*tx).await?;
    tx.commit().await?;
    swarm::lead_visitors(engine, service_id).await.ok();
    engine.apply_routes(&server).await
}

/// Makes the containers what the database says: the live version, or none.
pub(crate) async fn bring_back(engine: &Engine, service_id: &str) {
    let result = async {
        let db = engine.cx.db.read();
        let live = match Found::find_active(db, service_id).await {
            Ok(found) if StackSettings::read(&found.service.settings.0)?.stopped => None,
            Ok(found) => found.service.live_deploy_id.clone().map(|live| (found, live)),
            Err(Error::NotFound { .. }) => None,
            Err(error) => return Err(error),
        };
        let Some((found, live)) = live else { return stop(engine, service_id).await };
        let version = Version::open_again(engine, &found, &find(engine, &live).await?).await?;
        run::apply(engine, &found, &version, Mode::Deploy, version.end(), None).await?;
        Ok(())
    };
    if let Err(error) = result.await {
        // Repair tries again within a minute.
        tracing::error!("the live version of {service_id} could not be brought back: {error}");
    }
}

/// Goes back to an earlier version, or on to the newest one when automatic deploys are resumed.
/// If it does not work, the live one comes back.
pub(crate) async fn switch_to(engine: &Engine, row: &deploys::Model, who: Who<'_>) -> Result<()> {
    if row.state != DeployState::Ready {
        return Err(Error::conflict("Only a deploy that was ready can go live again."));
    }
    let _lock = lock_soon(&row.service_id).await?;
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    if found.service.kind != ServiceKind::Compose {
        return Err(Error::NotBuiltYet);
    }
    if who != Who::Chosen && !is_newer(engine, &found, row).await? {
        return Ok(());
    }
    // First of all, so that the log hides the values that it starts with.
    let renewed = version::renew(engine, &found, row).await;
    let hidden = values(&open_env(&engine.cx, renewed.as_ref().unwrap_or(row))?);
    let log = log::Writer::start(engine, &row.id, &hidden).await?;
    let result = async {
        let now = StackSettings::read(&found.service.settings.0)?;
        let mut version = Version::open(engine, &found, &renewed?)?;
        if version.settings.swarm && !now.swarm {
            return Err(Error::conflict(
                "This version ran on a Docker Swarm. It was switched off for this project since \
                 then, and only the owner of this install can switch it on again.",
            ));
        }
        let missing = version.project.folders_not_in(&now.server_folders);
        if !missing.is_empty() {
            return Err(Error::conflict(format!(
                "This version uses folders of the server that are not allowed any more: {}.",
                missing.join(", ")
            )));
        }
        if version.settings.open_ports {
            version.project.check_ports()?;
        }
        count(engine, &row.service_id, &version.settings).await?;
        let end = version.end();
        let beside = run::apply(engine, &found, &version, Mode::Update, end, Some(&log)).await?;
        run::check(engine, &found, &version, &beside, end).await?;
        save_doors(engine, &found, &mut version, &beside).await?;
        let live = switch::change(engine, row, who).await?;
        if live {
            now_live(engine, &row.service_id).await;
            take_over(engine, &found, &beside).await;
        }
        if live && now.stopped {
            started(engine, &row.service_id).await?;
        }
        Ok(live)
    }
    .await;
    let result = match result {
        Ok(true) => Ok(()),
        Ok(false) => {
            bring_back(engine, &row.service_id).await;
            Ok(())
        }
        Err(error) => {
            let reason = log.hide(&error.public_message());
            log.say(&format!("It could not go live again: {reason}")).await;
            bring_back(engine, &row.service_id).await;
            Err(if matches!(error, Error::Internal(_)) { error } else { Error::conflict(reason) })
        }
    };
    log.finish().await;
    result
}

/// Starts a version that `save_version` saved, in place of the one that runs, and waits until it
/// works. Then it is ready, but not live yet: `make_live` does that.
///
/// The caller holds `lock`, and starts the version before if this one fails.
pub async fn up(engine: &Engine, service_id: &str, version_id: &str) -> Result<()> {
    let row = version_of(engine, service_id, version_id).await?;
    let found = Found::find_active(engine.cx.db.read(), service_id).await?;
    let env = open_env(&engine.cx, &row)?;
    let log = log::Writer::start(engine, version_id, &values(&env)).await?;
    let result = async {
        let row = if row.state == DeployState::Ready {
            row.clone()
        } else {
            let never = CancellationToken::new();
            {
                let row = row.clone();
                let turn = Turn::Now;
                let row = prepare::prepare(engine, &found, row, &env, turn, &log, &never).await?;
                row.ok_or_else(|| Error::not_found("deploy"))?
            }
        };
        let version = Version::open(engine, &found, &row)?;
        let end = version.end();
        let beside = run::apply(engine, &found, &version, Mode::Deploy, end, Some(&log)).await?;
        run::check(engine, &found, &version, &beside, end).await
    }
    .await;
    let result = match result {
        Err(error) if !matches!(error, Error::Internal(_)) => {
            let reason = log.hide(&error.public_message());
            log.say(&reason).await;
            Err(Error::conflict(reason))
        }
        result => result,
    };
    log.finish().await;
    if row.state != DeployState::Ready {
        // A version that no job knows is saved as canceled.
        let started = row.state != DeployState::Canceled;
        let mut change = row.into_active_model();
        change.state = Set(if result.is_ok() { DeployState::Ready } else { DeployState::Failed });
        change.reason = Set(result.as_ref().err().map(Error::public_message));
        if result.is_ok() {
            change.ready_at = Set(Some(engine.cx.clock.now_ms()));
        }
        let tx = engine.cx.db.begin_write().await?;
        let now = deploys::Entity::find_by_id(version_id).one(&*tx).await?;
        if started && now.as_ref().is_some_and(|now| now.state == DeployState::Canceled) {
            // A person was faster. What they chose stays.
            return Err(stopped());
        }
        if let Some(now) = now.filter(|_| result.is_err()) {
            // Silent for a version that no job knows: whoever started it tells about it.
            alert::failed(engine, &tx, &now).await?;
        }
        change.update(&*tx).await?;
        tx.commit().await?;
    }
    result
}

/// Leads visitors to a version that `up` started. The caller holds `lock`.
pub async fn make_live(engine: &Engine, service_id: &str, version_id: &str) -> Result<()> {
    let row = version_of(engine, service_id, version_id).await?;
    let was_stopped = is_stopped(engine, service_id).await?;
    switch::change(engine, &row, Who::Chosen).await?;
    now_live(engine, service_id).await;
    if was_stopped { started(engine, service_id).await } else { Ok(()) }
}

/// Starts the live version on the server that `found` names, and waits until it works. Nothing if
/// there is none, or a person stopped it. The caller holds `lock`.
pub(crate) async fn start(engine: &Engine, found: &Found) -> Result<()> {
    if StackSettings::read(&found.service.settings.0)?.stopped {
        return Ok(());
    }
    let Some(live) = &found.service.live_deploy_id else { return Ok(()) };
    let version = Version::open_again(engine, found, &find(engine, live).await?).await?;
    let end = version.end();
    let beside = run::apply(engine, found, &version, Mode::Deploy, end, None).await?;
    run::check(engine, found, &version, &beside, end).await
}

/// The images of a version that are on the server.
pub(crate) async fn images(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
) -> Result<Vec<String>> {
    let version = Version::open(engine, found, row)?;
    if !version.project.server_folders().is_empty() {
        return Err(Error::conflict(
            "This project uses folders of its server, which cannot move with it.",
        ));
    }
    let mut all = host.images(&format!("podnest-app/{}", found.service.id)).await?;
    let own = format!(":{}-", row.id);
    all.retain(|image| {
        image.contains(&own) || version.settings.images.values().any(|i| i == image)
    });
    Ok(all)
}

/// Removes the containers of a project. Its volumes stay. The caller holds `lock`.
pub async fn stop(engine: &Engine, service_id: &str) -> Result<()> {
    let service = Found::find(engine.cx.db.read(), service_id).await?.service;
    swarm::stop(engine, &service).await?;
    let host = engine.host(&service.server_id).await?;
    let own = run::containers(&*host).await?.remove(service_id).unwrap_or_default();
    run::remove(&*host, own.into_iter().map(|c| (c.name, Vec::new())).collect(), None).await
}

/// The volumes of a version, for example to back them up. The name of each in Docker is its ID.
pub async fn volumes(
    engine: &Engine,
    service_id: &str,
    version_id: &str,
) -> Result<Vec<volumes::Model>> {
    let row = version_of(engine, service_id, version_id).await?;
    let found = Found::find(engine.cx.db.read(), service_id).await?;
    let version = Version::open(engine, &found, &row)?;
    Ok(files::ensure_volumes(engine, &found, &version).await?.into_values().collect())
}

async fn version_of(engine: &Engine, service_id: &str, id: &str) -> Result<deploys::Model> {
    let row = find(engine, id).await?;
    if row.service_id == service_id { Ok(row) } else { Err(Error::not_found("version")) }
}

/// Refuses a version that a limit does not allow.
async fn count(engine: &Engine, service_id: &str, settings: &StackSettings) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    count_version(&tx, service_id, settings).await?;
    tx.commit().await
}

/// The version before does not count in the limits any more.
async fn now_live(engine: &Engine, service_id: &str) {
    let saved = async {
        let tx = engine.cx.db.begin_write().await?;
        count_live(&tx, service_id).await?;
        tx.commit().await
    };
    // The new version is live all the same. Until the next deploy, too much counts.
    if let Err(error) = saved.await {
        tracing::warn!("the limits of {service_id} still count the version before: {error}");
    }
    // It works on the project's own server. Repair tries again for another one that is away.
    swarm::lead_visitors(engine, service_id).await.ok();
}

async fn save(engine: &Engine, change: deploys::ActiveModel) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    change.update(&*tx).await?;
    tx.commit().await
}

/// Removes what was built for a version that will never run.
async fn remove_images(engine: &Engine, found: &Found, row: &deploys::Model) {
    let result = async {
        let host = engine.host(&found.service.server_id).await?;
        for image in StackSettings::read(&row.settings.0)?.images.values() {
            host.remove_image(image).await?;
            swarm::remove_image(engine, &row.service_id, image).await?;
        }
        Ok::<_, Error>(())
    };
    if let Err(error) = result.await {
        tracing::warn!("images of {} stay for now: {error}", row.id);
    }
}

/// Only the last versions can come back, because images are what fills a disk.
async fn remove_old(engine: &Engine, found: &Found) -> Result<()> {
    let old = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&found.service.id))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .order_by_desc(deploys::Column::Number)
        .all(engine.cx.db.read())
        .await?;
    // The first is the live one.
    for row in old.into_iter().skip(1 + IMAGES_KEPT) {
        let mut settings = StackSettings::read(&row.settings.0)?;
        if settings.images.is_empty() {
            continue;
        }
        remove_images(engine, found, &row).await;
        settings.images = BTreeMap::new();
        let mut change = row.into_active_model();
        change.settings = Set(Json(settings.to_json()));
        save(engine, change).await?;
    }
    Ok(())
}

impl Version {
    /// When it must work.
    pub(crate) fn end(&self) -> Instant {
        Instant::now() + Duration::from_secs(self.settings.timeout_seconds.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_job_does_not_wait_an_hour_for_a_backup() {
        let copying = lock("svc_busy").await;
        let error = lock_soon("svc_busy").await.unwrap_err().public_message();
        assert!(error.contains("still busy"), "{error}");
        drop(copying);
        lock_soon("svc_busy").await.unwrap();
    }
}
