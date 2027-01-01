//! Finds out whether what a Swarm runs works.

use std::{collections::HashMap, time::Duration};

use bollard::{
    models::{Task, TaskState},
    query_parameters::ListTasksOptionsBuilder,
};
use podnest_actions::areas::{
    compose::{After, Restart, Web},
    services::Found,
    swarm::placed,
};
use podnest_core::{Error, Result};
use tokio::time::{Instant, sleep};

use super::{
    LOOK_EVERY, cluster::Cluster, cluster_of, made_from_of, network::explain, running, short,
};
use crate::{
    Engine,
    compose::{Guess, MADE_FROM, Version, about, container_name, hint, problem},
    deploy::check::{SCRIPT, Seen, ask_beside, explain_crash},
};

/// How long everything must work without a crash.
const STEADY: Duration = Duration::from_secs(2);
/// Many apps crash until their database is ready.
const MAY_CRASH_FOR: Duration = Duration::from_secs(90);

/// What the tasks of one service say. Only those of its newest version count, except `old`.
#[derive(Default)]
struct Now {
    works: Vec<Task>,
    done: usize,
    /// The newest one that crashed or could not start.
    failed: Option<Task>,
    failures: usize,
    /// Of an earlier version.
    old: usize,
}

async fn look(cluster: &Cluster, name: &str, made_from: Option<&String>) -> Result<Now> {
    let filters = HashMap::from([("service", vec![name])]);
    let options = ListTasksOptionsBuilder::default().filters(&filters).build();
    let mut tasks = cluster.manager.list_tasks(Some(options)).await.map_err(explain)?;
    tasks.sort_by_key(|task| task.created_at.clone());
    let mut now = Now::default();
    for task in tasks {
        let labels = task.spec.as_ref().and_then(|spec| spec.container_spec.as_ref());
        let is_new = made_from_of(&labels.and_then(|spec| spec.labels.clone())).cloned();
        let state = task.status.as_ref().and_then(|status| status.state);
        if is_new.as_ref() != made_from {
            now.old += usize::from(state == Some(TaskState::RUNNING));
            continue;
        }
        match state {
            Some(TaskState::RUNNING) if task.desired_state == Some(TaskState::RUNNING) => {
                now.works.push(task);
            }
            // A service that should go on starts again.
            Some(TaskState::COMPLETE) => now.done += 1,
            Some(TaskState::FAILED | TaskState::REJECTED) => {
                now.failures += 1;
                now.failed = Some(task);
            }
            _ => {}
        }
    }
    Ok(now)
}

/// Waits for what another service needs.
pub(super) async fn wait_for(
    cluster: &Cluster,
    found: &Found,
    version: &Version,
    name: &str,
    after: After,
    end: Instant,
) -> Result<()> {
    let full = container_name(&found.service.id, name);
    let mut crashed = None;
    loop {
        let made_from = made_from(cluster, found, &full).await?;
        let now = look(cluster, &full, made_from.as_ref()).await?;
        let reached = match after {
            After::Done => now.done > 0,
            // A Swarm counts a container as running only when its test passed.
            After::Started | After::Healthy => !now.works.is_empty(),
        };
        if reached {
            return Ok(());
        }
        fail(cluster, version, name, &now, &mut crashed, end).await?;
        if Instant::now() >= end {
            let problem = if after == After::Done { "did not finish" } else { "was not ready" };
            let seconds = version.settings.timeout_seconds;
            return Err(Error::conflict(format!("{name} {problem} within {seconds} seconds.")));
        }
        sleep(LOOK_EVERY).await;
    }
}

async fn made_from(cluster: &Cluster, found: &Found, full: &str) -> Result<Option<String>> {
    let mut all = running(&cluster.manager, &found.service.id).await?;
    let service = all.remove(full);
    Ok(service.and_then(|service| service.spec?.labels?.remove(MADE_FROM)))
}

/// Fails if a service cannot get better by itself, with the reason a person should read.
async fn fail(
    cluster: &Cluster,
    version: &Version,
    name: &str,
    now: &Now,
    crashed: &mut Option<Instant>,
    end: Instant,
) -> Result<()> {
    let Some(task) = &now.failed else { return Ok(()) };
    let since = *crashed.get_or_insert_with(Instant::now);
    let service = version.project.services.get(name);
    let is_task = service.is_some_and(|service| service.restart == Restart::Never);
    let status = task.status.clone().unwrap_or_default();
    let container = status.container_status.as_ref().and_then(|c| c.container_id.clone());
    let member = task.node_id.as_deref().and_then(|node| cluster.member(node));
    let state = match (member, container.filter(|id| !id.is_empty())) {
        (Some(member), Some(id)) => member.host.state(&id).await?,
        _ => None,
    };
    let for_good = is_task || state.as_ref().is_some_and(|state| state.out_of_memory);
    if !for_good && since.elapsed() < MAY_CRASH_FOR && Instant::now() < end {
        return Ok(());
    }
    let memory = service.and_then(|service| service.memory_mb);
    let memory = memory.unwrap_or(version.settings.memory_mb);
    Err(match (member, state) {
        (Some(member), Some(state)) => {
            let error = about(name, explain_crash(&*member.host, &state, memory).await);
            match service {
                Some(service) => hint(service, state.exit_code, error),
                None => error,
            }
        }
        _ => {
            let reason = status.err.or(status.message).unwrap_or_default();
            Error::conflict(format!("{name} could not start: {}", reason.trim()))
        }
    })
}

/// Waits until every service has all its containers and every page answers. `false` means that the
/// page nobody named is no website.
pub(crate) async fn check(
    engine: &Engine,
    found: &Found,
    version: &Version,
    end: Instant,
) -> Result<bool> {
    let placed = placed(engine.cx.db.read(), &found.service.id).await?;
    let placed = placed.ok_or_else(|| Error::conflict("The project is not on a Docker Swarm."))?;
    let cluster = cluster_of(engine, &found.service.server_id, &placed).await?;
    settle(&cluster, found, version, end).await?;
    let mut is_website = true;
    for web in &version.settings.web {
        is_website = page(&cluster, found, version, web, end).await?;
    }
    Ok(is_website)
}

async fn settle(cluster: &Cluster, found: &Found, version: &Version, end: Instant) -> Result<()> {
    let mut good_since: Option<Instant> = None;
    let mut crashed: HashMap<&String, Option<Instant>> = HashMap::new();
    let mut failures: HashMap<&String, usize> = HashMap::new();
    loop {
        let services = running(&cluster.manager, &found.service.id).await?;
        let mut waits = None;
        for (name, service) in &version.project.services {
            let full = container_name(&found.service.id, name);
            let made_from = services.get(&full).and_then(super::made_from);
            if made_from.is_none() {
                return Err(Error::conflict(format!("{} is gone.", short(&full))));
            }
            let now = look(cluster, &full, made_from).await?;
            let crashed_again = failures.insert(name, now.failures) != Some(now.failures);
            let enough = match service.restart {
                Restart::Never => now.done > 0,
                Restart::OnFailure => now.done + now.works.len() >= service.on_swarm() as usize,
                Restart::Always => now.works.len() >= service.on_swarm() as usize,
            };
            if !enough {
                fail(cluster, version, name, &now, crashed.entry(name).or_default(), end).await?;
            }
            if !enough || now.old > 0 || crashed_again {
                waits = Some((name, now.works.len(), service.on_swarm()));
            }
        }
        match waits {
            None => {
                if good_since.get_or_insert_with(Instant::now).elapsed() >= STEADY {
                    return Ok(());
                }
            }
            Some((name, works, copies)) => {
                good_since = None;
                if Instant::now() >= end {
                    let seconds = version.settings.timeout_seconds;
                    return Err(Error::conflict(format!(
                        "{name} was not ready within {seconds} seconds: {works} of {copies} \
                         containers work."
                    )));
                }
            }
        }
        sleep(LOOK_EVERY).await;
    }
}

/// Asks for a page the way Caddy does, on one of the servers that run it.
async fn page(
    cluster: &Cluster,
    found: &Found,
    version: &Version,
    web: &Web,
    end: Instant,
) -> Result<bool> {
    let full = container_name(&found.service.id, &web.service);
    let seconds = version.settings.timeout_seconds;
    let mut guess = Guess::of(version);
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_secs();
        let mut took = Duration::ZERO;
        let made_from = made_from(cluster, found, &full).await?;
        let now = look(cluster, &full, made_from.as_ref()).await?;
        let place = now.works.iter().find_map(|task| {
            let member = cluster.member(task.node_id.as_deref()?)?;
            let container =
                task.status.as_ref()?.container_status.as_ref()?.container_id.clone()?;
            Some((member, container))
        });
        let mut seen = Err(Error::conflict(format!("{} is not running.", web.service)));
        if let Some((member, container)) = place {
            let (port, (wait, how)) = (web.port.to_string(), guess.how(left));
            let asked_at = Instant::now();
            let command = ["sh", "-c", SCRIPT, "sh", &port, &web.path, &wait, how];
            let asked =
                ask_beside(&*member.host, &container, web.https, &command.map(str::to_owned)).await;
            seen = asked.map(|output| Seen::read(&String::from_utf8_lossy(&output.out)));
            took = asked_at.elapsed();
        }
        if seen.as_ref().is_ok_and(|seen| seen.status.is_some_and(|status| status < 500)) {
            return Ok(true);
        }
        if seen.as_ref().is_ok_and(|seen| guess.is_wrong(seen, web.port, took, left)) {
            return Ok(false);
        }
        if left == 0 {
            return Err(Error::conflict(problem(web, &seen?, seconds)));
        }
        sleep(LOOK_EVERY).await;
    }
}
