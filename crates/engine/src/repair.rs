//! Brings Docker and Caddy back to what the database says, after a crash, a reboot, or a person
//! who removed something by hand. The database is always right.

mod copies;
mod crashes;
mod start;
pub(crate) mod tell;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    time::Duration,
};

use futures_util::future::join_all;
use podnest_actions::areas::{
    app_sleep::is_asleep,
    backups::is_going_back,
    deploys::{RUNNING, is_stopped},
    moves::left,
    servers::{OFFLINE, WAITING},
    services::Found,
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, environments, jobs, servers, services},
    kinds::{DeployState, JobState, ServiceKind},
    queue::JobKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use tokio::time::timeout;

use crate::{
    Engine,
    backups::{self, with_deploy},
    commands, compose,
    deploy::{
        self,
        copies::{names, wanted},
    },
    host::{ContainerState, ENVIRONMENT, Host},
    server_moves,
    sites::live,
    spread, swarm,
    work::{Every, Handler},
};

pub use crashes::look_for_crashes;
pub use start::{Machine, after_start, may_build};

/// How long repair waits for whoever holds an app. A copy of its files takes longer, and starts the app
/// itself afterwards.
const A_MOMENT: Duration = Duration::from_secs(2);

/// What repair remembers while engine runs.
#[derive(Default)]
pub struct Memory {
    start: start::Start,
    /// By the name of the container.
    crashes: tokio::sync::Mutex<HashMap<String, crashes::Seen>>,
    pub(crate) autoscale: crate::autoscale::Memory,
    /// When `self_heal` asked an app last.
    asked: std::sync::Mutex<HashMap<String, i64>>,
}

impl Memory {
    pub(crate) fn asked(&self) -> std::sync::MutexGuard<'_, HashMap<String, i64>> {
        self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Whether nobody can say how the apps of a server are: it does not answer, or never did.
pub(crate) fn away(server: &servers::Model) -> bool {
    [WAITING, OFFLINE].contains(&&*server.status)
}

/// What repair had to do. Empty means that everything was right.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Live containers that were missing.
    pub started: Vec<String>,
    /// Containers that run without a reason. They sleep in a moment.
    pub stopped: Vec<String>,
    /// Containers that belong to nothing.
    pub removed: Vec<String>,
    /// Deploys that nobody works on any more.
    pub failed: Vec<String>,
}

inventory::submit! {
    Every { name: "repair", seconds: 60, run: |engine| Box::pin(async move { repair(&engine).await.map(drop) }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: "repair",
        run: |engine, job, _| Box::pin(async move {
            repair_server(&engine, &job.server_id).await?;
            compose::repair_server(&engine, &job.server_id).await
        }),
    }
}

inventory::submit! {
    // For changes that only move addresses, such as a new domain.
    Handler {
        kind: JobKind::Update,
        name: "routes.apply",
        run: |engine, job, _| Box::pin(async move {
            // The job itself always runs here, but the app's Caddy is on the app's server.
            let id = job.payload["service_id"].as_str().unwrap_or_default();
            let left = left(engine.cx.db.read(), id).await?;
            let service = services::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
            let server = service.map_or(job.server_id, |service| service.server_id);
            let own = engine.apply_routes(&server).await;
            // A login or a blocked address counts on every server that visitors can come through.
            let others = swarm::lead_visitors(&engine, id).await;
            own?;
            // Those that the app has just left still send visitors to it.
            for left in left {
                engine.apply_routes(&left.server_id).await?;
            }
            others
        }),
    }
}

/// Repairs every server. One that cannot be reached does not keep the others waiting.
pub async fn repair(engine: &Engine) -> Result<RepairReport> {
    // One without an answer is repaired when it is back, and a new one after its first check.
    let there = servers::Entity::find()
        .filter(servers::Column::Status.is_not_in([WAITING, OFFLINE]))
        .all(engine.cx.db.read())
        .await?;
    let mut all = RepairReport::default();
    let mut problem = None;
    for result in join_all(there.iter().map(|server| repair_server(engine, &server.id))).await {
        match result {
            Ok(report) => {
                all.started.extend(report.started);
                all.stopped.extend(report.stopped);
                all.removed.extend(report.removed);
                all.failed.extend(report.failed);
            }
            Err(error) => problem = Some(error),
        }
    }
    problem.map_or(Ok(all), Err)
}

pub async fn repair_server(engine: &Engine, server_id: &str) -> Result<RepairReport> {
    let db = engine.cx.db.read();
    let host = engine.host(server_id).await?;
    let mut report =
        RepairReport { failed: give_up(engine, server_id).await?, ..Default::default() };

    with_deploy::end_given_up(engine).await?;
    // The containers first, so that one that goes live in the meantime is not taken for an old one.
    let all = host.list().await?;
    deploy::end_forgotten(engine, &*host, &all).await?;
    commands::end_forgotten(engine, &*host, &all).await?;
    let containers: HashMap<String, _> = all
        .into_iter()
        // Other areas look after their own.
        .filter(|state| state.labels.contains_key(deploy::DEPLOY))
        .map(|state| (state.name.clone(), state))
        .collect();
    let live = live(engine, server_id).await?;
    // `spread` starts these itself, because they may need their image first.
    let copies = spread::live_on(engine, server_id).await?;
    let keep: HashSet<String> =
        copies.iter().chain(&live).flat_map(|(_, row)| names(row)).collect();
    let runs = |state: &ContainerState| state.running || state.restarting;
    for (service, row) in &live {
        let wanted = wanted(engine, row).await?;
        if wanted.iter().all(|name| containers.get(name).is_some_and(runs)) {
            if service.kind == ServiceKind::App
                && service.server_id == server_id
                && let Err(error) = ports_of(engine, &*host, service, row).await
            {
                tracing::error!("the ports of {} are not right: {error}", row.id);
            }
            continue;
        }
        // Its files are copied now, or somebody starts it. Other checks hold it only for a moment, and
        // must not keep an app offline until the next repair.
        let Ok(held) = timeout(A_MOMENT, compose::lock(&service.id)).await else { continue };
        // Engine ended in the middle of a restore, so the files may be half. It goes on by itself, and
        // then starts the app.
        if backups::is_restoring(db, &service.id).await? {
            continue;
        }
        // A person may have switched since the list was made, or a backup may have come and gone.
        let mut found = Found::find_active(db, &service.id).await?;
        let moved = found.service.server_id != server_id;
        if (!moved && found.service.live_deploy_id.as_ref() != Some(&row.id))
            || is_stopped(db, &service.id).await?
            || is_asleep(db, &service.id).await?
        {
            continue;
        }
        let mut missing = Vec::new();
        for name in wanted {
            if !host.state(&name).await?.as_ref().is_some_and(runs) {
                missing.push(name);
            }
        }
        if missing.is_empty() {
            continue;
        }
        // It moved with its data since the list was made, and must never run on both.
        let stays = |(id, _): &(String, String)| *id == service.id;
        if moved && !server_moves::still_on(engine, server_id).await?.iter().any(stays) {
            continue;
        }
        // Its database is being restored, and nothing may write to it meanwhile.
        if is_going_back(db, &service.id).await? {
            continue;
        }
        found.service.server_id = server_id.to_owned();
        let started = async {
            let row = deploy::renew_for(engine, &found, row, &missing).await?;
            let started = deploy::start_these(engine, &found, &row, &missing, &held).await;
            // Also after an error, because some of the containers may run.
            let off = deploy::stop_if_off(engine, &*host, &row).await?;
            started.map(|_| off)
        };
        match started.await {
            Ok(true) => {}
            Ok(false) => report.started.push(row.id.clone()),
            // The other sites still need their repair.
            Err(error) => tracing::error!("{} is live but cannot start: {error}", row.id),
        }
    }

    // Several copies of a version have its ID in their labels.
    let version = |state: &ContainerState| state.labels.get(deploy::DEPLOY).cloned();
    let ids: BTreeSet<String> = containers.values().filter_map(version).collect();
    let rows = deploys::Entity::find().filter(deploys::Column::Id.is_in(ids)).all(db).await?;
    let known = environments::Entity::find().all(db).await?;
    let environments: HashSet<String> = known.into_iter().map(|known| known.id).collect();
    let rows: HashMap<&str, &deploys::Model> = rows.iter().map(|row| (&*row.id, row)).collect();
    for (name, state) in &containers {
        if keep.contains(name.as_str()) {
            continue;
        }
        match state.labels.get(deploy::DEPLOY).and_then(|id| rows.get(id.as_str())) {
            Some(row) if RUNNING.contains(&row.state) => {}
            Some(row) if row.state == DeployState::Ready => {
                if server_moves::remove_lost(engine, &*host, server_id, row, state).await? {
                    report.removed.push(name.clone());
                    continue;
                }
                let awake = state.running || state.restarting;
                if awake && stop_later(engine, row).await? {
                    report.stopped.push(name.clone());
                }
            }
            // One of an environment nobody knows is not ours to remove: the database may be an
            // older copy, or another install may use the same Docker.
            None if !environments.contains(state.labels.get(ENVIRONMENT).unwrap_or(name)) => {
                tracing::warn!("the container {name} is not in the database, so it is left alone");
            }
            _ => {
                host.remove(name).await?;
                report.removed.push(name.clone());
            }
        }
    }

    // Caddy forgets the networks when its container is made again.
    let caddy = engine.caddy(server_id).await?;
    let in_use: HashSet<&str> =
        live.iter().chain(&copies).map(|(s, _)| &*s.environment_id).collect();
    for id in in_use {
        if let Err(error) = caddy.join(id).await {
            tracing::error!("Caddy cannot reach the environment {id}: {error}");
        }
    }
    engine.apply_routes(server_id).await?;
    if report != RepairReport::default() {
        tracing::warn!("repaired: {report:?}");
    }
    Ok(report)
}

async fn ports_of(
    engine: &Engine,
    host: &dyn Host,
    service: &services::Model,
    row: &deploys::Model,
) -> Result<()> {
    let found = Found::find_active(engine.cx.db.read(), &service.id).await?;
    if is_going_back(engine.cx.db.read(), &service.id).await? {
        return Ok(());
    }
    deploy::ports::repair(engine, host, &found, row).await
}

/// Lets an old version finish its requests, unless a job already decides about it. Returns whether
/// something was wrong: an app that was just deleted always stops this way.
async fn stop_later(engine: &Engine, row: &deploys::Model) -> Result<bool> {
    let group = podnest_actions::areas::deploys::switch_group(&row.service_id);
    if deploy::ending::is_ending(engine.cx.db.read(), &row.id).await? {
        return Ok(false);
    }
    let tx = engine.cx.db.begin_write().await?;
    let decided = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&*tx)
        .await?
        .iter()
        .any(|job| job.payload.0["deploy_id"] == *row.id);
    let service = services::Entity::find_by_id(&row.service_id).one(&*tx).await?;
    let Some(service) = service.filter(|_| !decided) else { return Ok(false) };
    let live = service.live_deploy_id.as_ref() == Some(&row.id)
        && service.deleted_at.is_none()
        && !is_stopped(&*tx, &service.id).await?
        && !is_asleep(&*tx, &service.id).await?;
    if live {
        return Ok(false);
    }
    // In the bin, there is no other version that could take over.
    let after = if service.deleted_at.is_some() { 0 } else { deploy::GRACE_MS };
    deploy::sleep_later(engine, &tx, &service, &row.id, after).await?;
    tx.commit().await?;
    Ok(service.deleted_at.is_none())
}

/// Deploys whose job the queue gave up, because it was interrupted too often.
async fn give_up(engine: &Engine, server_id: &str) -> Result<Vec<String>> {
    let db = engine.cx.db.read();
    let open =
        deploys::Entity::find().filter(deploys::Column::State.is_in(RUNNING)).all(db).await?;
    let mut failed = Vec::new();
    for row in open {
        let tx = engine.cx.db.begin_write().await?;
        let row = deploys::Entity::find_by_id(&row.id).one(&*tx).await?;
        let Some(row) = row.filter(|row| RUNNING.contains(&row.state)) else { continue };
        let service = services::Entity::find_by_id(&row.service_id).one(&*tx).await?;
        if service.is_none_or(|service| service.server_id != server_id) {
            continue;
        }
        // One-click services start with a job of another kind.
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Kind.is_in([JobKind::Deploy, JobKind::Update]))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .all(&*tx)
            .await?;
        if jobs.iter().any(|job| job.payload.0["deploy_id"] == *row.id) {
            continue;
        }
        failed.push(row.id.clone());
        deploy::alert::failed(engine, &tx, &row).await?;
        let step = row.state;
        let mut row = row.into_active_model();
        row.state = Set(DeployState::Failed);
        row.failed_step = Set(Some(step));
        row.reason = Set(Some("It was interrupted twice, so it was stopped.".to_owned()));
        row.update(&*tx).await?;
        tx.commit().await?;
    }
    Ok(failed)
}
