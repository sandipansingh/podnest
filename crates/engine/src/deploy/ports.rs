//! Ports of the server that lead to an app.
//!
//! Only one container can have a port. So a new version starts without them, and gets them once it is
//! live: the old one stops, and the new one starts again with the ports. A version that does not work
//! never takes them away from the one that does.

use podnest_actions::areas::{
    app_sleep::is_asleep,
    backups::is_going_back,
    deploy_times::{is_deploying, is_held},
    deploys::{deploy_group, is_stopped, switch_group},
    ports::{self, AppPort, PortProtocol, save_problem},
    services::Found,
};
use podnest_core::{ContainerSpec, Error, Port, Result, before_port};
use podnest_db::{
    entities::{deploys, jobs},
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use tokio::sync::OwnedMutexGuard;

use super::{SERVICE, check, renew, start, stop_if_off, stop_version};
use crate::{
    Engine,
    backups::is_restoring,
    compose,
    host::{ContainerState, HELPER_IMAGE, Host},
};

/// The label with the ports that a container opens on the server.
const PORTS: &str = "dev.podnest.ports";

fn label(ports: &[AppPort]) -> String {
    let one = |port: &AppPort| {
        let end = if port.protocol == PortProtocol::Udp { "/udp" } else { "" };
        let start = match port.address {
            _ if port.local_only => "127.0.0.1:".to_owned(),
            address => address.map(before_port).unwrap_or_default(),
        };
        format!("{start}{}:{}{end}", port.server, port.container)
    };
    ports.iter().map(one).collect::<Vec<_>>().join(",")
}

fn has_ports(state: &ContainerState) -> bool {
    state.labels.get(PORTS).is_some_and(|ports| !ports.is_empty())
}

/// The ports that this version gets now: none, unless it is the live one.
async fn wanted(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<Vec<AppPort>> {
    let db = engine.cx.db.read();
    // `found` may be older than a switch.
    let now = Found::find(db, &found.service.id).await?.service;
    if now.live_deploy_id.as_ref() != Some(&row.id) {
        return Ok(Vec::new());
    }
    ports::of(db, &now.id).await
}

fn set(spec: &mut ContainerSpec, ports: &[AppPort]) {
    let port = |port: &AppPort| Port {
        container: port.container,
        server: port.server,
        udp: port.protocol == PortProtocol::Udp,
        local_only: port.local_only,
        address: port.address,
    };
    spec.ports = ports.iter().map(port).collect();
    spec.labels.insert(PORTS.to_owned(), label(ports));
}

/// Starts the container of a version, with the ports if it is live. An app whose port another
/// program took runs without its ports, because its website may still work.
pub(super) async fn start_with(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    mut spec: ContainerSpec,
) -> Result<()> {
    let ports = wanted(engine, found, row).await?;
    if ports.is_empty() {
        return host.start(&spec).await.map(drop);
    }
    for state in host.list().await? {
        let of_app = state.labels.get(SERVICE) == Some(&found.service.id);
        if of_app && state.name != spec.name && state.running && has_ports(&state) {
            let old = super::find(engine, &state.name).await?;
            stop_version(host, &old).await?;
        }
    }
    set(&mut spec, &ports);
    let problem = match host.start(&spec).await {
        Ok(_) => None,
        Err(error @ Error::Conflict { .. }) => {
            host.remove(&spec.name).await?;
            set(&mut spec, &[]);
            host.start(&spec).await?;
            tracing::error!("{} runs without its ports: {error}", row.id);
            Some(error.public_message())
        }
        Err(error) => return Err(error),
    };
    let db = engine.cx.db.read();
    if ports::problem(db, &found.service.id).await? != problem {
        let tx = engine.cx.db.begin_write().await?;
        save_problem(&tx, &found.service.id, problem.as_deref()).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Whether the container of the live version should start again, to get other ports or none.
async fn is_wrong(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
) -> Result<bool> {
    let id = &found.service.id;
    let db = engine.cx.db.read();
    let ports = wanted(engine, found, row).await?;
    let Some(state) = host.state(&row.id).await? else { return Ok(false) };
    let has = state.labels.get(PORTS).map(String::as_str).unwrap_or_default();
    if has == label(&ports) || is_stopped(db, id).await? || is_asleep(db, id).await? {
        return Ok(false);
    }
    // Without this, an app would restart every minute while another program has its port.
    Ok(!has.is_empty()
        || ports::problem(db, id).await?.is_none()
        || are_free(host, found, &ports).await?)
}

/// Gives the live version its ports, or takes away those it should not have any more. Returns why it
/// runs without them. The caller may hold `compose::lock` of the app already.
pub(super) async fn follow(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    held: Option<&OwnedMutexGuard<()>>,
) -> Result<Option<String>> {
    if !is_wrong(engine, host, found, row).await? {
        return Ok(None);
    }
    let own;
    let held = match held {
        Some(held) => held,
        None => {
            own = compose::lock_soon(&found.service.id).await?;
            // Whoever had it may have started, stopped or moved the app.
            let now = Found::find_active(engine.cx.db.read(), &found.service.id).await?.service;
            if now.server_id != found.service.server_id
                || !is_wrong(engine, host, found, row).await?
            {
                return Ok(None);
            }
            &own
        }
    };
    // A restore holds the lock only in parts, so the files may be half. The repair does this later.
    if is_restoring(engine.cx.db.read(), &found.service.id).await? {
        return Ok(None);
    }
    let row = &renew(engine, found, row).await?;
    start(engine, found, row, held).await?;
    if stop_if_off(engine, host, row).await? {
        return Ok(None);
    }
    check::check_wanted(engine, host, row).await?;
    ports::problem(engine.cx.db.read(), &found.service.id).await
}

/// Whether a job of the app changes its containers now, or is about to.
pub(crate) async fn is_busy(engine: &Engine, id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    let busy = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.is_in([switch_group(id), deploy_group(id)]))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    // One that waits for the end of a quiet time can wait for days.
    Ok(busy.iter().any(|job| !is_held(job)) || is_deploying(db, id).await?)
}

/// The same for the repair, unless a job of the app is about to do it.
pub(crate) async fn repair(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
) -> Result<()> {
    let db = engine.cx.db.read();
    let id = &found.service.id;
    if is_busy(engine, id).await? {
        return Ok(());
    }
    // Its files are copied now, or somebody starts it.
    let Some(held) = compose::try_lock(id) else { return Ok(()) };
    if is_going_back(db, id).await? {
        return Ok(());
    }
    follow(engine, host, found, row, Some(&held)).await.map(drop)
}

/// Only Docker can tell, so this opens the ports for a moment with a container that does nothing.
async fn are_free(host: &dyn Host, found: &Found, ports: &[AppPort]) -> Result<bool> {
    host.pull_image(HELPER_IMAGE).await?;
    let mut helper = ContainerSpec {
        // No person can give a database a name with a "_".
        name: format!("ports_{}", found.service.id),
        image: HELPER_IMAGE.into(),
        command: Some(vec!["true".into()]),
        environment_id: found.service.environment_id.clone(),
        memory_mb: 16,
        ..Default::default()
    };
    set(&mut helper, ports);
    host.remove(&helper.name).await?;
    let started = host.start(&helper).await;
    host.remove(&helper.name).await?;
    match started {
        Ok(_) => Ok(true),
        Err(Error::Conflict { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}
