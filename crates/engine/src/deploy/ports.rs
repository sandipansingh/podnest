//! Ports of the server that lead to an app.
//!
//! Only one container can have a port. So a new version starts without them, and gets them once it is
//! live: the old one stops, and the new one starts again with the ports. A version that does not work
//! never takes them away from the one that does.

use podnest_actions::areas::{
    deploys::{RUNNING, deploy_group, is_stopped, switch_group},
    ports::{self, AppPort, PortProtocol, save_problem},
    services::Found,
};
use podnest_core::{ContainerSpec, Error, Port, Result};
use podnest_db::{
    entities::{deploys, jobs},
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::{SERVICE, check, sleep::stop_time, start};
use crate::{
    Engine,
    host::{ContainerState, HELPER_IMAGE, Host},
};

/// The label with the ports that a container opens on the server.
const PORTS: &str = "dev.podnest.ports";

fn label(ports: &[AppPort]) -> String {
    let one = |port: &AppPort| {
        let end = if port.protocol == PortProtocol::Udp { "/udp" } else { "" };
        format!("{}:{}{end}", port.server, port.container)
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
            host.stop(&state.name, stop_time(&old)).await?;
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

/// Gives the live version its ports, or takes away those it should not have any more. Returns why it
/// runs without them.
pub(crate) async fn follow(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
) -> Result<Option<String>> {
    let id = &found.service.id;
    let db = engine.cx.db.read();
    let ports = wanted(engine, found, row).await?;
    let Some(state) = host.state(&row.id).await? else { return Ok(None) };
    let has = state.labels.get(PORTS).map(String::as_str).unwrap_or_default();
    if has == label(&ports) || is_stopped(db, id).await? {
        return Ok(None);
    }
    // Without this, an app would restart every minute while another program has its port.
    if has.is_empty()
        && ports::problem(db, id).await?.is_some()
        && !are_free(host, found, &ports).await?
    {
        return Ok(None);
    }
    start(engine, found, row).await?;
    check::check(host, row).await?;
    ports::problem(db, id).await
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
    let busy = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.is_in([switch_group(id), deploy_group(id)]))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    let deploys = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(id))
        .filter(deploys::Column::State.is_in(RUNNING));
    if busy.one(db).await?.is_some() || deploys.one(db).await?.is_some() {
        return Ok(());
    }
    follow(engine, host, found, row).await.map(drop)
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
