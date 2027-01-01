//! Brings projects back to what the database says.

use futures_util::future::join_all;
use podnest_actions::areas::{
    compose::{APPLY, StackSettings},
    services::Found,
    swarm::{self, placed},
    templates::TemplateSettings,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, environments, servers, services},
    kinds::ServiceKind,
    queue::JobKind,
    sea_orm::EntityTrait,
};

use super::{
    lock_soon,
    run::{self, Mode},
    stop, try_lock,
    version::{self, Version},
};
use crate::{
    Engine, backups,
    deploy::find,
    host::ENVIRONMENT,
    sites::live_of,
    work::{Every, Handler},
};

inventory::submit! {
    Every {
        name: "compose.repair",
        seconds: 60,
        run: |engine| Box::pin(async move { repair(&engine).await }),
    }
}

inventory::submit! {
    // After a person stopped, started or restarted a project.
    Handler {
        kind: JobKind::Switch,
        name: APPLY,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["service_id"].as_str().unwrap_or_default();
            let _lock = lock_soon(id).await?;
            engine.apply_routes(&job.server_id).await?;
            crate::swarm::lead_visitors(&engine, id).await.ok();
            follow(&engine, id, true).await
        }),
    }
}

/// The projects that are not in the bin, each with its live version.
pub(super) async fn live(
    engine: &Engine,
    server_id: &str,
) -> Result<Vec<(services::Model, deploys::Model)>> {
    live_of(engine, server_id, &[ServiceKind::Compose, ServiceKind::Template]).await
}

/// Every project whose visitors may come to a server. One on a Docker Swarm can be reached through
/// each of its servers.
pub(super) async fn seen_at(
    engine: &Engine,
    server_id: &str,
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let mut all = live(engine, server_id).await?;
    for (id, placed) in swarm::all(engine.cx.db.read()).await? {
        if !placed.servers.iter().any(|server| server == server_id) {
            continue;
        }
        let Some(service) = services::Entity::find_by_id(&id).one(engine.cx.db.read()).await?
        else {
            continue;
        };
        if service.server_id != server_id {
            let own = live(engine, &service.server_id).await?;
            all.extend(own.into_iter().filter(|(service, _)| service.id == id));
        }
    }
    Ok(all)
}

/// Repairs the projects on every server. One that cannot be reached does not keep the others
/// waiting.
pub async fn repair(engine: &Engine) -> Result<()> {
    let mut result = Ok(());
    for server in servers::Entity::find().all(engine.cx.db.read()).await? {
        match repair_server(engine, &server.id).await {
            Ok(()) | Err(Error::NotBuiltYet) => {}
            Err(error) => result = Err(error),
        }
    }
    result
}

pub(crate) async fn repair_server(engine: &Engine, server_id: &str) -> Result<()> {
    let live = live(engine, server_id).await?;
    let host = engine.host(server_id).await?;
    for (service_id, own) in run::containers(&*host).await? {
        if live.iter().any(|(service, _)| service.id == service_id) {
            continue;
        }
        if let Err(error) = remove_dead(engine, server_id, &service_id, &own).await {
            tracing::error!("the containers of {service_id} could not be removed: {error}");
        }
    }
    // Side by side, because one may wait minutes for its database.
    join_all(live.iter().map(async |(service, _)| {
        if let Err(error) = repair_one(engine, &service.id).await {
            tracing::error!("the project {} could not be repaired: {error}", service.id);
        }
    }))
    .await;
    Ok(())
}

async fn repair_one(engine: &Engine, service_id: &str) -> Result<()> {
    let repaired = repair_live(engine, service_id).await;
    // Who removes a deleted project skips it while its lock is held, so whoever held it looks again.
    // It asks under the lock, because a person may bring the project back.
    let db = engine.cx.db.read();
    if let Some(_lock) = try_lock(service_id)
        && let Err(Error::NotFound { .. }) = Found::find_active(db, service_id).await
        && Found::find(db, service_id).await.is_ok()
    {
        stop(engine, service_id).await?;
    }
    repaired
}

async fn repair_live(engine: &Engine, service_id: &str) -> Result<()> {
    // Somebody is changing it, and leaves it right.
    let Some(_lock) = try_lock(service_id) else { return Ok(()) };
    // `swarm::repair` does it, also while the project's own server is away.
    if placed(engine.cx.db.read(), service_id).await?.is_some() {
        return Ok(());
    }
    // Engine ended in the middle of a restore, so the files may be half. It goes on by itself, and
    // then starts the project.
    if backups::is_restoring(engine.cx.db.read(), service_id).await? {
        return Ok(());
    }
    follow(engine, service_id, false).await
}

/// Makes the containers of one project what the database says. The caller holds its lock. `asked` is
/// true after a person started or restarted it. Only then it gets the new address of a database,
/// because a repair must not restart a project that works.
pub(crate) async fn follow(engine: &Engine, service_id: &str, asked: bool) -> Result<()> {
    let found = match Found::find_active(engine.cx.db.read(), service_id).await {
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?,
    };
    if found.service.kind == ServiceKind::Template
        && TemplateSettings::of(&found.service)?.is_updating()
    {
        // The old version must not run before its data is back. `templates.unfinished` does both.
        return Ok(());
    }
    if StackSettings::read(&found.service.settings.0)?.stopped {
        return stop(engine, service_id).await;
    }
    let Some(id) = &found.service.live_deploy_id else { return Ok(()) };
    let row = find(engine, id).await?;
    let row = if asked { version::renew(engine, &found, &row).await? } else { row };
    let version = Version::open(engine, &found, &row)?;
    run::apply(engine, &found, &version, Mode::Repair, &mut version.end(), None).await?;
    Ok(())
}

/// Containers of a project that is in the bin, gone, or has no live version.
async fn remove_dead(
    engine: &Engine,
    server_id: &str,
    service_id: &str,
    own: &[crate::host::ContainerState],
) -> Result<()> {
    let Some(_lock) = try_lock(service_id) else { return Ok(()) };
    let db = engine.cx.db.read();
    match Found::find(db, service_id).await {
        Ok(found) => {
            let active = Found::find_active(db, service_id).await.is_ok();
            if active && found.service.live_deploy_id.is_some() {
                return Ok(());
            }
            stop(engine, service_id).await
        }
        Err(Error::NotFound { .. }) => {
            // One of an environment nobody knows is not ours to remove: the database may be an
            // older copy, or another install may use the same Docker.
            let environment = own.first().and_then(|state| state.labels.get(ENVIRONMENT));
            let Some(environment) = environment else { return Ok(()) };
            if environments::Entity::find_by_id(environment).one(db).await?.is_none() {
                return Ok(());
            }
            let own = own.iter().map(|state| (state.name.clone(), Vec::new())).collect();
            run::remove(&*engine.host(server_id).await?, own, None).await
        }
        Err(error) => Err(error),
    }
}
