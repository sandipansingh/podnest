//! Runs a Compose project on a Docker Swarm that a person made on their servers.
//!
//! `compose` does everything else: the versions, the file, the images, going back. It calls
//! `apply` instead of starting containers itself when a version has the setting `swarm`.
//!
//! What a Swarm does by itself is not safe for the apps of several teams, so three things are done
//! another way here:
//! - Podnest's firewall covers the bridge through which containers go out (`firewall.rs`).
//! - A Swarm never downloads an image. Podnest brings each one to the servers, and names it by its
//!   ID (`images.rs`).
//! - No server opens a port. Visitors come through Caddy, with the login gate and the rules of the
//!   site (`spec.rs`).
//!
//! A container only comes to a server that Podnest made ready for this project: the servers have a
//! label for each project (`Cluster::mark`).

mod check;
mod cluster;
mod firewall;
mod images;
mod look;
mod network;
mod spec;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use bollard::{
    Docker,
    models::{Service, VolumeCreateRequest},
    query_parameters::{ListServicesOptionsBuilder, UpdateServiceOptionsBuilder},
};
use futures_util::future::join_all;
use podnest_actions::areas::{
    compose::{From, Restart, StackSettings},
    services::Found,
    swarm::{self as saved, Placed, placed},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, services, volumes},
    sea_orm::EntityTrait,
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep};

pub(crate) use check::check;
use check::wait_for;
use cluster::{Cluster, Member};
pub use look::routes;
use network::{explain, status};
use spec::Wanted;

use crate::{
    Engine, backups,
    compose::{self, MADE_FROM, Mode, Planned, Version, files, say},
    deploy::{SERVICE, log},
    host::{ENVIRONMENT, labels},
    network as environments,
    work::Every,
};

/// The label of everything that a Swarm runs for Podnest, with the name of the service in the Swarm.
pub(crate) const SWARM: &str = "dev.podnest.swarm";
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// A container gets up to ten minutes to end by itself.
const LONGEST_STOP: Duration = Duration::from_secs(11 * 60);

static PLAIN: AtomicBool = AtomicBool::new(false);

/// Lets the servers talk without encryption. Only for tests on computers whose Linux cannot do it.
#[doc(hidden)]
pub fn allow_plain_for_tests() {
    PLAIN.store(true, Ordering::Relaxed);
}

fn plain_is_fine() -> bool {
    PLAIN.load(Ordering::Relaxed)
}

inventory::submit! {
    Every {
        name: "swarm.repair",
        seconds: 60,
        run: |engine| Box::pin(async move { repair(&engine).await }),
    }
}

fn hash(text: &str) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Makes the Swarm run what the version says. What is right already keeps running.
pub(crate) async fn apply(
    engine: &Engine,
    found: &Found,
    version: &Version,
    mode: Mode,
    end: Instant,
    log: Option<&log::Writer>,
) -> Result<()> {
    let service_id = &found.service.id;
    let volumes = files::ensure_volumes(engine, found, version).await?;
    let planned = compose::plan(found, version, &volumes)?;
    let names = spec::names(planned.iter().map(|plan| &plan.spec))?;

    let before = placed(engine.cx.db.read(), service_id).await?;
    let known = before.as_ref().map(|placed| (&*placed.cluster, &*placed.own_node));
    let cluster = Cluster::find(engine, &found.service.server_id, known).await?;
    for reason in &cluster.left_out {
        say(log, format!("Not used: {reason}")).await;
    }
    // Saved first, so that whatever is made from here on is found again after a crash.
    let mut place = Placed {
        cluster: cluster.id.clone(),
        own_node: cluster.own_node.clone(),
        servers: before.map(|before| before.servers).unwrap_or_default(),
    };
    save(engine, service_id, &place).await?;

    let images = images::find(&cluster, &planned).await?;
    let ready = prepare(engine, found, version, &cluster, &images, &volumes, mode, log).await?;
    if ready.is_empty() {
        return Err(Error::conflict("No server of the Docker Swarm is ready for this project."));
    }
    let stays =
        version.project.services.values().any(podnest_actions::areas::compose::Service::stays);
    let own_is_ready = ready.iter().any(|member| member.node_id == cluster.own_node);
    if stays && !own_is_ready && mode == Mode::Deploy {
        return Err(Error::conflict(
            "The project keeps data on its own server, and that server is not ready.",
        ));
    }
    network::ensure(&cluster.manager, service_id, &found.service.environment_id).await?;
    let nodes: Vec<&str> = ready.iter().map(|member| &*member.node_id).collect();
    cluster.mark(service_id, &nodes).await?;
    let mut servers = Vec::new();
    for member in &ready {
        // Without this server, the site can still be reached through the others.
        match engine.caddy(&member.server_id).await?.join(service_id).await {
            Ok(()) => servers.push(member.server_id.clone()),
            Err(error) => tracing::error!("Caddy on {} is not in: {error}", member.name),
        }
    }
    let moved = servers != place.servers;
    place.servers = servers;
    save(engine, service_id, &place).await?;

    // Containers from before the project came to the Swarm. They may use the same volumes.
    if let Ok(host) = engine.host(&found.service.server_id).await
        && own_is_ready
    {
        let old = compose::containers(&*host).await?.remove(service_id).unwrap_or_default();
        let old = old.into_iter().map(|state| (state.name, Vec::new())).collect();
        compose::remove(&*host, old, log).await?;
    }

    let mut there = running(&cluster.manager, service_id).await?;
    let is_wanted = |name: &String| planned.iter().any(|plan| plan.spec.name == *name);
    for name in there.keys().filter(|name| !is_wanted(name)).cloned().collect::<Vec<_>>() {
        say(log, format!("Stopping {}", short(&name))).await;
        delete(&cluster.manager, &name).await?;
        there.remove(&name);
        wait_until_gone(&cluster, service_id, Some(&name)).await?;
    }
    for plan in &planned {
        let node = stays_put(version, plan).then_some(&*cluster.own_node);
        let nobody = BTreeSet::new();
        let image = images.get(&plan.name).ok_or_else(|| gone(&plan.name))?;
        let wanted = spec::service(&Wanted {
            service_id,
            spec: &plan.spec,
            made_from: plan.spec.labels.get(MADE_FROM).map_or("", String::as_str),
            image_id: &image.id,
            image_labels: &image.labels,
            copies: version.project.services.get(&plan.name).map_or(1, |one| one.on_swarm()),
            is_task: plan.restart == Restart::Never,
            node,
            names: names.get(&plan.spec.name).unwrap_or(&nobody),
        })
        .map_err(|error| compose::about(&plan.name, error))?;
        let is_task = plan.restart == Restart::Never;
        let old = there.get(&plan.spec.name);
        let same = old.is_some_and(|old| made_from(old) == made_from_of(&wanted.labels));
        // Tasks that ended run again with a deploy, like with `docker compose up`.
        if same && !(is_task && mode == Mode::Deploy) {
            continue;
        }
        for (name, after) in &plan.after {
            wait_for(&cluster, found, version, name, *after, end).await?;
        }
        say(log, format!("Starting {}", plan.name)).await;
        let was_task = old.is_some_and(is_a_task);
        match old {
            Some(old) if !is_task && !was_task => {
                update(&cluster.manager, old, wanted).await?;
            }
            old => {
                if old.is_some() {
                    delete(&cluster.manager, &plan.spec.name).await?;
                    wait_until_gone(&cluster, service_id, Some(&plan.spec.name)).await?;
                }
                cluster.manager.create_service(wanted, None).await.map_err(explain)?;
            }
        }
    }
    if moved && mode == Mode::Repair {
        lead_visitors(engine, service_id).await.ok();
    }
    Ok(())
}

fn stays_put(version: &Version, plan: &Planned) -> bool {
    version.project.services.get(&plan.name).is_some_and(|service| service.stays())
}

fn short(name: &str) -> &str {
    name.split_once('-').map_or(name, |(_, name)| name)
}

fn gone(name: &str) -> Error {
    Error::conflict(format!("The image of {name} is not on the server any more. Deploy it again."))
}

fn made_from(service: &Service) -> Option<&String> {
    made_from_of(&service.spec.as_ref()?.labels)
}

fn made_from_of(labels: &Option<HashMap<String, String>>) -> Option<&String> {
    labels.as_ref()?.get(MADE_FROM)
}

fn is_a_task(service: &Service) -> bool {
    let mode = service.spec.as_ref().and_then(|spec| spec.mode.as_ref());
    mode.is_some_and(|mode| mode.replicated_job.is_some())
}

async fn save(engine: &Engine, service_id: &str, place: &Placed) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    saved::place(&tx, service_id, place).await?;
    tx.commit().await
}

/// Brings everything a container needs to each server. Returns those that have it all.
#[allow(clippy::too_many_arguments)]
async fn prepare<'a>(
    engine: &Engine,
    found: &Found,
    version: &Version,
    cluster: &'a Cluster,
    images: &BTreeMap<String, images::Image>,
    volumes: &BTreeMap<String, volumes::Model>,
    mode: Mode,
    log: Option<&log::Writer>,
) -> Result<Vec<&'a Member>> {
    let environment_id = &found.service.environment_id;
    let one = async |member: &Member| {
        network::check_way_out(&member.docker).await?;
        let guarded = firewall::ensure(engine, &member.server_id, mode == Mode::Deploy).await;
        guarded.map_err(|error| {
            tracing::error!("the firewall for a Swarm on {}: {error:?}", member.name);
            Error::conflict(
                "Podnest's firewall could not be put on its Docker Swarm network. Check the server \
                 again, then deploy",
            )
        })?;
        images::bring(cluster, member, images).await?;
        if member.node_id == cluster.own_node {
            let used = version.project.services.values().flat_map(|service| &service.mounts);
            for mount in used {
                if let From::Volume(name) = &mount.from
                    && let Some(volume) = volumes.get(name)
                {
                    ensure_volume(&member.docker, &volume.id, environment_id).await?;
                }
            }
        }
        if let Some(folder) = volumes.get(files::FOLDER) {
            environments::ensure(&engine.cx.db, &*member.host, environment_id).await?;
            files::put(&*member.host, found, version, &folder.id).await?;
        }
        Ok::<_, Error>(())
    };
    let mut ready = Vec::new();
    for member in &cluster.members {
        match one(member).await {
            Ok(()) => ready.push(member),
            Err(error) => {
                tracing::warn!("{} is not ready for {}: {error}", member.name, found.service.id);
                let reason = error.public_message();
                say(log, format!("Not used: {}: {reason}", member.name)).await;
            }
        }
    }
    Ok(ready)
}

/// A Swarm would make a missing volume without Podnest's labels, and then no backup finds it.
async fn ensure_volume(docker: &Docker, name: &str, environment_id: &str) -> Result<()> {
    let request = VolumeCreateRequest {
        name: Some(name.to_owned()),
        labels: Some(labels(environment_id)),
        ..Default::default()
    };
    // Returns the existing volume if there is one.
    let volume = docker.create_volume(request).await.map_err(explain)?;
    if volume.labels.get(ENVIRONMENT).is_some_and(|owner| owner == environment_id) {
        return Ok(());
    }
    Err(Error::conflict(format!("The volume {name} belongs to something else.")))
}

/// The services of a project in the Swarm, by name.
async fn running(manager: &Docker, service_id: &str) -> Result<HashMap<String, Service>> {
    let own = HashMap::from([("label", vec![format!("{SERVICE}={service_id}")])]);
    let options = ListServicesOptionsBuilder::default().filters(&own).build();
    let found = manager.list_services(Some(options)).await.map_err(explain)?;
    let name = |service: &Service| service.spec.as_ref()?.name.clone();
    Ok(found.into_iter().filter_map(|service| Some((name(&service)?, service))).collect())
}

async fn update(
    manager: &Docker,
    old: &Service,
    wanted: bollard::models::ServiceSpec,
) -> Result<()> {
    let id = old.id.clone().unwrap_or_default();
    for last in [false, true] {
        let now = manager.inspect_service(&id, None).await.map_err(explain)?;
        let version = now.version.and_then(|version| version.index).unwrap_or_default();
        let options = UpdateServiceOptionsBuilder::default().version(version as i32).build();
        match manager.update_service(&id, wanted.clone(), options, None).await {
            Ok(_) => return Ok(()),
            // The Swarm itself writes there too.
            Err(error) if !last && error.to_string().contains("out of sequence") => {}
            Err(error) => return Err(explain(error)),
        }
    }
    Ok(())
}

async fn delete(manager: &Docker, name: &str) -> Result<()> {
    match manager.delete_service(name).await {
        Err(error) if status(&error) != Some(404) => Err(explain(error)),
        _ => Ok(()),
    }
}

/// Waits until no container of the project runs on any server that answers. A Swarm forgets a
/// service before its containers have ended, and they may still write into a volume.
async fn wait_until_gone(cluster: &Cluster, service_id: &str, name: Option<&str>) -> Result<()> {
    let end = Instant::now() + LONGEST_STOP;
    for member in &cluster.members {
        loop {
            let all = member.host.list().await?;
            let runs = all.iter().any(|state| {
                let label = |label: &str| state.labels.get(label).map(String::as_str);
                (state.running || state.restarting)
                    && label(SERVICE) == Some(service_id)
                    && label(SWARM)
                        .is_some_and(|own| !own.is_empty() && name.is_none_or(|n| n == own))
            });
            if !runs {
                break;
            }
            if Instant::now() >= end {
                return Err(Error::conflict("A container of the project does not stop."));
            }
            sleep(LOOK_EVERY).await;
        }
    }
    Ok(())
}

async fn cluster_of(engine: &Engine, server_id: &str, placed: &Placed) -> Result<Cluster> {
    Cluster::find(engine, server_id, Some((&placed.cluster, &placed.own_node))).await
}

/// Stops a project on its Swarm. Its volumes and networks stay. Fine if it is on none.
pub(crate) async fn stop(engine: &Engine, service: &services::Model) -> Result<()> {
    let Some(placed) = placed(engine.cx.db.read(), &service.id).await? else { return Ok(()) };
    let cluster = cluster_of(engine, &service.server_id, &placed).await?;
    stop_on(&cluster, &service.id).await
}

async fn stop_on(cluster: &Cluster, service_id: &str) -> Result<()> {
    for name in running(&cluster.manager, service_id).await?.into_keys() {
        delete(&cluster.manager, &name).await?;
    }
    wait_until_gone(cluster, service_id, None).await
}

/// Takes a project off its Swarm. Its volumes stay. Fine if it is on none.
pub(crate) async fn remove(engine: &Engine, service: &services::Model) -> Result<()> {
    let Some(placed) = placed(engine.cx.db.read(), &service.id).await? else { return Ok(()) };
    take_off(engine, &service.id, &service.server_id, &placed).await
}

async fn take_off(
    engine: &Engine,
    service_id: &str,
    server_id: &str,
    placed: &Placed,
) -> Result<()> {
    let cluster = cluster_of(engine, server_id, placed).await?;
    stop_on(&cluster, service_id).await?;
    cluster.mark(service_id, &[]).await?;
    for member in &cluster.members {
        engine.caddy(&member.server_id).await?.leave(service_id).await.ok();
        if member.server_id != server_id {
            for image in member.host.images(&format!("podnest-app/{service_id}")).await? {
                member.host.remove_image(&image).await?;
            }
        }
    }
    let end = Instant::now() + Duration::from_secs(20);
    let mut left = true;
    while left && Instant::now() < end {
        left = !network::remove(&cluster.manager, service_id).await?;
        for member in &cluster.members {
            left |= !network::remove(&member.docker, service_id).await?;
        }
        if left {
            sleep(LOOK_EVERY).await;
        }
    }
    if left {
        // They are empty, and in nobody's way.
        tracing::warn!("a network of {service_id} on the Docker Swarm could not be removed");
    }
    let tx = engine.cx.db.begin_write().await?;
    saved::forget(&tx, service_id).await?;
    let is_last = saved::all(&*tx).await?.is_empty();
    tx.commit().await?;
    if is_last {
        for member in &cluster.members {
            // Too strict is no danger, so this is not tried again.
            if let Err(error) = firewall::lift(engine, &member.server_id).await {
                tracing::warn!("the firewall for a Swarm stays on {}: {error}", member.name);
            }
        }
    }
    Ok(())
}

/// Makes Caddy on every server of the project send visitors to it. The project's own server is done
/// by whoever makes a version live.
pub(crate) async fn lead_visitors(engine: &Engine, service_id: &str) -> Result<()> {
    let Some(placed) = placed(engine.cx.db.read(), service_id).await? else { return Ok(()) };
    let all = placed.servers.iter().map(async |server| {
        let result = engine.apply_routes(server).await;
        result.inspect_err(|error| {
            tracing::error!("{server} does not lead visitors to {service_id} yet: {error}");
        })
    });
    // All of them get their try, then the first problem is told.
    join_all(all).await.into_iter().collect()
}

/// Removes an image from the servers that got a copy.
pub(crate) async fn remove_image(engine: &Engine, service_id: &str, image: &str) -> Result<()> {
    let Some(placed) = placed(engine.cx.db.read(), service_id).await? else { return Ok(()) };
    for server in &placed.servers {
        if let Err(error) = engine.host(server).await?.remove_image(image).await {
            tracing::warn!("{image} stays on {server} for now: {error}");
        }
    }
    Ok(())
}

/// Brings every project that is or was on a Swarm back to what the database says. This also makes
/// servers ready that came back, and works while a project's own server is away.
pub async fn repair(engine: &Engine) -> Result<()> {
    for (service_id, placed) in saved::all(engine.cx.db.read()).await? {
        // Somebody is changing it, and leaves it right.
        let Some(_lock) = compose::try_lock(&service_id) else { continue };
        if let Err(error) = repair_one(engine, &service_id, &placed).await {
            tracing::error!("{service_id} on its Docker Swarm could not be repaired: {error}");
        }
    }
    Ok(())
}

async fn repair_one(engine: &Engine, service_id: &str, placed: &Placed) -> Result<()> {
    let db = engine.cx.db.read();
    let found = match Found::find_active(db, service_id).await {
        Ok(found) => found,
        Err(Error::NotFound { .. }) => {
            return match services::Entity::find_by_id(service_id).one(db).await? {
                // In the bin, or its project is.
                Some(service) => stop(engine, &service).await,
                None => {
                    let server = placed.servers.first().cloned().unwrap_or_default();
                    take_off(engine, service_id, &server, placed).await
                }
            };
        }
        Err(error) => return Err(error),
    };
    // Engine ended in the middle of a restore, so the files may be half. It goes on by itself, and
    // then starts the project.
    if backups::is_restoring(db, service_id).await? {
        return Ok(());
    }
    if StackSettings::read(&found.service.settings.0)?.stopped {
        return stop(engine, &found.service).await;
    }
    let live = match &found.service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await?,
        None => None,
    };
    let Some(live) = live else { return remove(engine, &found.service).await };
    let version = Version::open(engine, &found, &live)?;
    if !version.settings.swarm {
        // `compose::repair` starts it on its own server again.
        return remove(engine, &found.service).await;
    }
    apply(engine, &found, &version, Mode::Repair, version.end(), None).await
}
