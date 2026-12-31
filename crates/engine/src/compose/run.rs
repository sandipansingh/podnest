//! Changes the containers of a project, and finds out whether they work.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use futures_util::future::try_join_all;
use podnest_actions::areas::{
    compose::{After, Restart, Web},
    services::Found,
};
use podnest_core::{Error, Result};
use tokio::time::{Instant, sleep};

use super::{
    COMPOSE, files,
    plan::{MADE_FROM, Planned, container_name, plan},
    version::Version,
};
use crate::{
    Engine,
    deploy::{
        SERVICE,
        check::{SCRIPT, Seen, explain_crash},
        log, source,
    },
    host::{ContainerState, Health, Host},
    network,
    swarm::{self, SWARM},
};

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Many apps crash until their database is ready. Docker waits longer after each crash, so this is
/// about a minute and a half.
const CRASHES_ALLOWED: u32 = 10;
/// How long everything must work without a crash.
const STEADY: Duration = Duration::from_secs(2);
const STOP_SECONDS: u32 = 10;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    /// Tasks that ended run again, like with `docker compose up`.
    Deploy,
    /// Only what is missing or wrong is started.
    Repair,
}

/// The containers of all projects on a server, by service. Those of a Docker Swarm are not here,
/// because only the Swarm may touch them.
pub(crate) async fn containers(host: &dyn Host) -> Result<HashMap<String, Vec<ContainerState>>> {
    let mut all: HashMap<String, Vec<_>> = HashMap::new();
    for state in host.list().await? {
        // An image can bring the label, but only without a value.
        let ours = state.labels.get(COMPOSE).is_some_and(|name| !name.is_empty())
            && state.labels.get(SWARM).is_none_or(String::is_empty);
        if let (true, Some(service)) = (ours, state.labels.get(SERVICE).cloned()) {
            all.entry(service).or_default().push(state);
        }
    }
    Ok(all)
}

pub(crate) async fn say(log: Option<&log::Writer>, text: impl AsRef<str>) {
    if let Some(log) = log {
        log.say(text.as_ref()).await;
    }
}

/// Makes the containers what the version says. What is right already keeps running.
pub(super) async fn apply(
    engine: &Engine,
    found: &Found,
    version: &Version,
    mode: Mode,
    end: Instant,
    log: Option<&log::Writer>,
) -> Result<()> {
    if version.settings.swarm {
        return swarm::apply(engine, found, version, mode, end, log).await;
    }
    // Two containers must never use one volume, so what is on a Swarm goes first.
    swarm::remove(engine, &found.service).await?;
    let server = &found.service.server_id;
    let host = engine.host(server).await?;
    let volumes = files::ensure_volumes(engine, found, version).await?;
    let mut planned = plan(found, version, &volumes)?;
    let there = containers(&*host).await?.remove(&found.service.id).unwrap_or_default();
    let right = |plan: &Planned| {
        there.iter().any(|state| state.name == plan.spec.name && is_right(state, plan, mode))
    };
    let start: Vec<bool> = planned.iter().map(|plan| !right(plan)).collect();
    let keep = |state: &ContainerState| {
        planned.iter().zip(&start).any(|(plan, start)| !start && plan.spec.name == state.name)
    };

    // Everything that can fail comes before the first container is stopped.
    if start.contains(&true) {
        for plan in &planned {
            if host.image_id(&plan.spec.image).await?.is_some() {
                continue;
            }
            let service = version.project.services.get(&plan.name);
            let from = service.filter(|service| service.build.is_none());
            let Some(image) = from.and_then(|service| service.image.as_deref()) else {
                return Err(Error::conflict(format!(
                    "The image of {} is not on the server any more. Please deploy it again.",
                    plan.name
                )));
            };
            source::take_image(engine, found, &*host, image, None, &plan.spec.image).await?;
        }
        network::ensure(&engine.cx.db, &*host, &found.service.environment_id).await?;
    }
    engine.caddy(server).await?.join(&found.service.environment_id).await?;

    // The ones that need others stop first.
    let after = |state: &ContainerState| {
        let plan = planned.iter().find(|plan| plan.spec.name == state.name);
        let after = plan.into_iter().flat_map(|plan| plan.after.keys());
        after.map(|name| container_name(&found.service.id, name)).collect()
    };
    let old = there.iter().filter(|state| !keep(state));
    let old = old.map(|state| (state.name.clone(), after(state))).collect();
    remove(&*host, old, log).await?;

    if start.contains(&true)
        && let Some(folder) = volumes.get(files::FOLDER)
    {
        files::put(&*host, found, version, &folder.id).await?;
    }
    for (plan, start) in planned.iter_mut().zip(start) {
        if !start {
            continue;
        }
        for (name, after) in &plan.after {
            wait_for(&*host, found, version, name, *after, end).await?;
        }
        say(log, format!("Starting {}", plan.name)).await;
        host.start(&plan.spec).await.map_err(|error| about(&plan.name, error))?;
    }
    Ok(())
}

fn is_right(state: &ContainerState, plan: &Planned, mode: Mode) -> bool {
    if state.labels.get(MADE_FROM) != plan.spec.labels.get(MADE_FROM) {
        return false;
    }
    if state.running || state.restarting {
        return true;
    }
    mode == Mode::Repair
        && match plan.restart {
            Restart::Always => false,
            Restart::OnFailure => state.exit_code == Some(0),
            Restart::Never => state.exit_code.is_some(),
        }
}

/// Stops and removes containers, each with the names it needs to be gone after it.
pub(crate) async fn remove(
    host: &dyn Host,
    mut left: Vec<(String, Vec<String>)>,
    log: Option<&log::Writer>,
) -> Result<()> {
    while !left.is_empty() {
        let needed: Vec<String> = left.iter().flat_map(|(_, after)| after.clone()).collect();
        let (mut now, mut later): (Vec<_>, Vec<_>) =
            left.into_iter().partition(|(name, _)| !needed.contains(name));
        if now.is_empty() {
            std::mem::swap(&mut now, &mut later);
        }
        for (name, _) in &now {
            say(log, format!("Stopping {}", name.split_once('-').map_or(&**name, |n| n.1))).await;
        }
        let gone = now.iter().map(async |(name, _)| {
            match host.stop(name, Duration::from_secs(STOP_SECONDS.into())).await {
                Err(Error::NotFound { .. }) => return Ok(()),
                // It is removed anyway.
                Err(error) => tracing::warn!("{name} did not stop: {error}"),
                Ok(()) => {}
            }
            host.remove(name).await
        });
        try_join_all(gone).await?;
        left = later;
    }
    Ok(())
}

pub(crate) fn about(name: &str, error: Error) -> Error {
    match error {
        error @ (Error::Internal(_) | Error::Forbidden { .. }) => error,
        error => Error::conflict(format!("{name}: {}", error.public_message())),
    }
}

async fn wait_for(
    host: &dyn Host,
    found: &Found,
    version: &Version,
    name: &str,
    after: After,
    end: Instant,
) -> Result<()> {
    let container = container_name(&found.service.id, name);
    loop {
        let now = look(host, version, name, &container).await?;
        let reached = match after {
            After::Started => true,
            After::Healthy => now == Now::Works,
            After::Done => now == Now::Done,
        };
        if reached {
            return Ok(());
        }
        if after != After::Done && now == Now::Done {
            return Err(Error::conflict(format!("{name} ended, but others need it.")));
        }
        if Instant::now() >= end {
            let problem = match after {
                After::Done => "did not finish",
                _ => "was not healthy",
            };
            let seconds = version.settings.timeout_seconds;
            return Err(Error::conflict(format!("{name} {problem} within {seconds} seconds.")));
        }
        sleep(LOOK_EVERY).await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Now {
    /// It runs, and its test passes if it has one.
    Works,
    Waits(Waits),
    /// It ended well, and need not run.
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Waits {
    Crashed,
    Unhealthy,
}

/// Fails if a container cannot get better by itself.
async fn look(host: &dyn Host, version: &Version, name: &str, container: &str) -> Result<Now> {
    let gone = || Error::conflict(format!("The container of {name} is gone."));
    let state = host.state(container).await?.ok_or_else(gone)?;
    let service = version.project.services.get(name).ok_or_else(gone)?;
    let ended = !state.running && !state.restarting;
    if ended && state.exit_code == Some(0) && service.restart != Restart::Always {
        return Ok(Now::Done);
    }
    let for_good = ended && service.restart == Restart::Never;
    if state.out_of_memory || for_good || state.restarts >= CRASHES_ALLOWED {
        let memory_mb = service.memory_mb.unwrap_or(version.settings.memory_mb);
        return Err(about(name, explain_crash(host, &state, memory_mb).await));
    }
    Ok(match (state.running, state.health) {
        (false, _) => Now::Waits(Waits::Crashed),
        (true, None | Some(Health::Healthy)) => Now::Works,
        (true, Some(_)) => Now::Waits(Waits::Unhealthy),
    })
}

/// Waits until every container works and every page answers. Fails with the reason a person should
/// read.
pub(super) async fn check(
    engine: &Engine,
    found: &Found,
    version: &Version,
    end: Instant,
) -> Result<()> {
    if version.settings.swarm {
        return swarm::check(engine, found, version, end).await;
    }
    let host = engine.host(&found.service.server_id).await?;
    settle(&*host, found, version, end).await?;
    for web in &version.settings.web {
        page(&*host, found, version, web, end).await?;
    }
    Ok(())
}

async fn settle(host: &dyn Host, found: &Found, version: &Version, end: Instant) -> Result<()> {
    let mut good_since: Option<Instant> = None;
    let mut before: BTreeMap<&String, u32> = BTreeMap::new();
    // One that crashes again and again may be running just when the time is over.
    let mut crashed = None;
    loop {
        let mut unhealthy = None;
        let mut steady = !before.is_empty();
        for name in version.project.services.keys() {
            let container = container_name(&found.service.id, name);
            let now = look(host, version, name, &container).await?;
            let state = host.state(&container).await?;
            let restarts = state.map(|state| state.restarts).unwrap_or_default();
            let again = before.insert(name, restarts).is_some_and(|last| last != restarts);
            if again || now == Now::Waits(Waits::Crashed) {
                crashed = Some((name, container));
                steady = false;
            } else if now == Now::Waits(Waits::Unhealthy) {
                unhealthy = Some(name);
                steady = false;
            }
        }
        if !steady {
            good_since = None;
        }
        let since = *good_since.get_or_insert_with(Instant::now);
        if steady && since.elapsed() >= STEADY {
            return Ok(());
        }
        if Instant::now() >= end {
            break Err(match (crashed, unhealthy) {
                (Some((name, container)), _) => match host.state(&container).await? {
                    Some(state) => {
                        about(name, explain_crash(host, &state, version.settings.memory_mb).await)
                    }
                    None => Error::conflict(format!("The container of {name} is gone.")),
                },
                (None, Some(name)) => {
                    let seconds = version.settings.timeout_seconds;
                    Error::conflict(format!("{name} was not healthy within {seconds} seconds."))
                }
                // Everything works, but there was no time left to be sure.
                (None, None) => return Ok(()),
            });
        }
        sleep(LOOK_EVERY).await;
    }
}

/// Asks for a page the way Caddy does.
async fn page(
    host: &dyn Host,
    found: &Found,
    version: &Version,
    web: &Web,
    end: Instant,
) -> Result<()> {
    let Web { service: name, port, path, .. } = web;
    let container = container_name(&found.service.id, name);
    let seconds = version.settings.timeout_seconds;
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_secs();
        // Short, so that a crash in between is noticed.
        let command = ["sh", "-c", SCRIPT, "sh", &port.to_string(), path, &left.min(5).to_string()];
        let asked = host.run_beside(&container, &command.map(str::to_owned)).await;
        let seen = asked.map(|output| Seen::read(&String::from_utf8_lossy(&output.out)));
        if seen.as_ref().is_ok_and(|seen| seen.status.is_some_and(|status| status < 500)) {
            return Ok(());
        }
        look(host, version, name, &container).await?;
        if left > 0 {
            sleep(LOOK_EVERY).await;
            continue;
        }
        return Err(Error::conflict(problem(web, &seen?, seconds)));
    }
}

/// Why a page does not count as working.
pub(crate) fn problem(web: &Web, seen: &Seen, seconds: u32) -> String {
    let Web { service: name, port, path, .. } = web;
    let open = seen.open.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
    if let Some(status) = seen.status {
        format!("{name} answered {path} with the error {status} for {seconds} seconds.")
    } else if seen.open.contains(port) {
        format!("{name} opened port {port}, but did not answer {path} in {seconds} seconds.")
    } else if seen.inside.contains(port) {
        format!(
            "{name} listens on port {port} only at 127.0.0.1, where visitors cannot reach it. \
             Make it listen on 0.0.0.0."
        )
    } else if open.is_empty() {
        format!("{name} did not open port {port} in {seconds} seconds.")
    } else {
        format!(
            "{name} did not open port {port} in {seconds} seconds. It listens on {open}. \
             Choose the right port in the settings of the page."
        )
    }
}
