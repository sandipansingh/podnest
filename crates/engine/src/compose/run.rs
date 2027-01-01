//! Changes the containers of a project, and finds out whether they work.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use futures_util::future::try_join_all;
use podnest_actions::areas::{
    compose::{After, Restart, Web, original},
    services::Found,
};
use podnest_core::{Error, Result, new_id};
use tokio::time::{Instant, sleep};

use super::{
    COMPOSE, files,
    learn::{self, Guess},
    missing::explain,
    plan::{
        DOOR, FILES, MADE_FROM, Planned, container_name, last_name, next_name, open_door, plan,
    },
    version::Version,
};
use crate::{
    Engine,
    deploy::{
        SERVICE,
        check::{SCRIPT, Seen, ask_beside, explain_crash},
        log, source,
    },
    host::{ContainerState, Health, Host},
    network,
    swarm::{self, SWARM},
};

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Many apps crash until their database is ready. Docker waits longer after each crash, so this is
/// about a minute and a half.
pub(super) const CRASHES_ALLOWED: u32 = 10;
/// How long everything must work without a crash.
const STEADY: Duration = Duration::from_secs(2);
/// For a container without a `stop_grace_period`.
const STOP_SECONDS: u32 = 10;
/// How long the page before may finish its requests after the last visitor was led to it.
const LAST_REQUESTS: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    /// Like `Deploy`, but pages that keep no data start next to the ones that run. The caller
    /// leads visitors to them and calls `take_over`.
    Update,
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

pub(crate) async fn say_of(log: Option<&log::Writer>, what: &str, part: &str) {
    if let Some(log) = log {
        log.say_of(what, part).await;
    }
}

/// The services whose next container runs next to the one that visitors see.
pub(super) type Beside = BTreeSet<String>;

fn now_at(found: &Found, beside: &Beside, name: &str) -> String {
    if beside.contains(name) {
        next_name(&found.service.id, name)
    } else {
        container_name(&found.service.id, name)
    }
}

/// Makes the containers what the version says. What is right already keeps running. `end` moves on by
/// the time that the old ones take to stop, because the new ones cannot start before.
pub(super) async fn apply(
    engine: &Engine,
    found: &Found,
    version: &Version,
    mode: Mode,
    end: &mut Instant,
    log: Option<&log::Writer>,
) -> Result<Beside> {
    if let Some(log) = log {
        log.is_about(version.project.services.keys().cloned());
    }
    let applied = change(engine, found, version, mode, end, log).await;
    applied.map_err(|error| explain(version, error))
}

async fn change(
    engine: &Engine,
    found: &Found,
    version: &Version,
    mode: Mode,
    end: &mut Instant,
    log: Option<&log::Writer>,
) -> Result<Beside> {
    if version.settings.swarm {
        // It replaces one copy after the other by itself.
        swarm::apply(engine, found, version, mode, *end, log).await?;
        return Ok(Beside::new());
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
    let kept = planned.iter().zip(&start).filter(|(_, start)| !**start);
    let mut stay: BTreeSet<String> = kept.map(|(plan, _)| plan.spec.name.clone()).collect();
    let mut room = 0;
    if start.contains(&true) {
        let own: BTreeSet<&str> = there.iter().map(|state| &*state.name).collect();
        let going =
            |state: &ContainerState| own.contains(&*state.name) && !stay.contains(&state.name);
        // A task may be over before the others start.
        let runs = |(plan, start): &(&Planned, &bool)| **start && plan.restart != Restart::Never;
        let coming = planned.iter().zip(&start).filter(runs).count();
        let environment = &found.service.environment_id;
        room = network::room_after(&host.list().await?, environment, going, coming)?;
    }

    let mut beside = Beside::new();
    // Copies share one, and whoever starts later joins those that stay.
    let mut doors: BTreeMap<String, String> = BTreeMap::new();
    let mut kept_copies = BTreeSet::new();
    for (plan, _) in planned.iter().zip(&start).filter(|(_, start)| !**start) {
        if version.settings.copies.contains_key(original(&plan.name)) {
            kept_copies.insert(original(&plan.name).to_owned());
            let state = there.iter().find(|state| state.name == plan.spec.name);
            if let Some(door) = state.and_then(door) {
                doors.insert(original(&plan.name).to_owned(), door.clone());
            }
        }
    }
    for (plan, start) in planned.iter_mut().zip(&start) {
        let old = there.iter().find(|state| state.name == plan.spec.name && state.running);
        let Some(old) = old.filter(|_| *start && mode == Mode::Update && plan.can_overlap) else {
            continue;
        };
        // A copy that stays is reached by the name of all. The next one is led to it by that too, so
        // it must not start before the old one is gone.
        let copies_stay = kept_copies.contains(original(&plan.name));
        if copies_stay {
            continue;
        }
        // Both do not fit, so the old one stops first.
        if room == 0 {
            continue;
        }
        // The files are in one place, so the old one would see the new ones.
        let reads_files = !plan.spec.mounts.is_empty() || !plan.spec.extras.parts.is_empty();
        if reads_files && old.labels.get(FILES) != plan.spec.labels.get(FILES) {
            continue;
        }
        room -= 1;
        let door = doors.entry(original(&plan.name).to_owned()).or_insert_with(|| new_id("door"));
        open_door(&mut plan.spec, door);
        stay.insert(old.name.clone());
        plan.spec.name = next_name(&found.service.id, &plan.name);
        beside.insert(plan.name.clone());
    }
    for (plan, start) in planned.iter_mut().zip(&start) {
        if *start
            && mode == Mode::Update
            && let Some(door) = doors.get(original(&plan.name))
        {
            open_door(&mut plan.spec, door);
        }
    }

    // Everything that can fail comes before the first container is stopped.
    if start.contains(&true) {
        for plan in &planned {
            if host.image_id(&plan.spec.image).await?.is_some() {
                continue;
            }
            let service = version.project.services.get(&plan.name);
            // Under the name of one that is built, a registry may have the image of a stranger.
            let is_built = version.project.built_by(&plan.name).is_some();
            let from = service.filter(|service| service.build.is_none() && !is_built);
            let Some(image) = from.and_then(|service| service.image.as_deref()) else {
                return Err(Error::conflict(format!(
                    "The image of {} is not on the server any more. Please deploy it again.",
                    plan.name
                )));
            };
            let registries = &version.registries;
            let login = source::login_among(engine, found, registries, image).await?;
            source::take_image(engine, found, &*host, image, login.as_ref(), &plan.spec.image)
                .await?;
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
    let old = there.iter().filter(|state| !stay.contains(&state.name));
    let old = old.map(|state| (state.name.clone(), after(state))).collect();
    let before = Instant::now();
    remove(&*host, old, log).await?;
    *end += before.elapsed();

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
            wait_for(&*host, (found, &beside), version, name, *after, *end).await?;
        }
        say_of(log, "Starting", &plan.name).await;
        host.start(&plan.spec).await.map_err(|error| about(&plan.name, error))?;
    }
    Ok(beside)
}

/// An image can bring the label, but only without a value.
fn door(state: &ContainerState) -> Option<&String> {
    state.labels.get(DOOR).filter(|door| !door.is_empty())
}

/// How visitors reach the services of a project now, where it is not by the usual name.
pub(super) async fn doors(
    host: &dyn Host,
    found: &Found,
    version: &Version,
    beside: &Beside,
) -> Result<BTreeMap<String, String>> {
    let mut doors = BTreeMap::new();
    for name in version.project.services.keys() {
        let state = host.state(&now_at(found, beside, name)).await?;
        if let Some(door) = state.as_ref().and_then(door) {
            doors.insert(name.clone(), door.clone());
        }
    }
    Ok(doors)
}

/// Ends an update of the live version: the new containers get the usual names, and the ones before
/// go away.
pub(super) async fn take_over(engine: &Engine, found: &Found, beside: &Beside) -> Result<()> {
    let server = &found.service.server_id;
    let host = engine.host(server).await?;
    if beside.is_empty() {
        return Ok(());
    }
    let id = &found.service.id;
    for name in beside {
        let usual = container_name(id, name);
        host.rename(&usual, &last_name(id, name)).await?;
        host.rename(&next_name(id, name), &usual).await?;
    }
    // Visitors are led to the new ones already, unless that failed. Then the ones before stay, and
    // repair ends this.
    engine.apply_routes(server).await?;
    sleep(LAST_REQUESTS).await;
    let last = beside.iter().map(|name| (last_name(id, name), Vec::new())).collect();
    remove(&*host, last, None).await
}

fn is_right(state: &ContainerState, plan: &Planned, mode: Mode) -> bool {
    if state.labels.get(MADE_FROM) != plan.spec.labels.get(MADE_FROM) {
        return false;
    }
    // Visitors are led to the name that is saved with the live version.
    if mode != Mode::Update && door(state) != plan.spec.labels.get(DOOR) {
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
            say_of(log, "Stopping", name.split_once('-').map_or(&**name, |n| n.1)).await;
        }
        let gone = now.iter().map(async |(name, _)| {
            let Some(state) = host.state(name).await? else { return Ok(()) };
            let seconds = state.stop_seconds.unwrap_or(STOP_SECONDS);
            match host.stop(name, Duration::from_secs(seconds.into())).await {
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
    (found, beside): (&Found, &Beside),
    version: &Version,
    name: &str,
    after: After,
    end: Instant,
) -> Result<()> {
    let container = now_at(found, beside, name);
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
        let error = about(name, explain_crash(host, &state, memory_mb).await);
        return Err(learn::hint(service, state.exit_code, error));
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
    version: &mut Version,
    beside: &Beside,
    end: Instant,
    log: Option<&log::Writer>,
) -> Result<()> {
    let before = version.settings.clone();
    let works = works(engine, found, version, beside, end, log).await;
    works.map_err(|error| explain(version, error))?;
    version.settings.guessed_page = false;
    if version.settings == before { Ok(()) } else { super::save_settings(engine, version).await }
}

async fn works(
    engine: &Engine,
    found: &Found,
    version: &mut Version,
    beside: &Beside,
    end: Instant,
    log: Option<&log::Writer>,
) -> Result<()> {
    let mut is_website = true;
    if version.settings.swarm {
        is_website = swarm::check(engine, found, version, end).await?;
    } else {
        let host = engine.host(&found.service.server_id).await?;
        let known = learn::known(engine, found).await;
        while let Some(name) = settle(&*host, (found, beside), version, &known, end).await? {
            say(log, learn::ran_once(&name)).await;
            version.project.run_once([&name]);
            version.settings.run_once.insert(name.clone());
            make_again(engine, &*host, found, version, &name).await?;
        }
        for web in &version.settings.web {
            is_website = page(&*host, (found, beside), version, web, end).await?;
            let copies = version.settings.copies.get(&web.service).copied().unwrap_or(1);
            for copy in (2..=copies).filter(|_| is_website) {
                let web = Web { service: format!("{}.{copy}", web.service), ..web.clone() };
                page(&*host, (found, beside), version, &web, end).await?;
            }
        }
    }
    if !is_website {
        version.settings.not_a_website = version.settings.web.pop();
        say(log, learn::NOT_A_WEBSITE).await;
    }
    Ok(())
}

/// Makes the container of one service again, after the version learned more about it.
async fn make_again(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    version: &Version,
    name: &str,
) -> Result<()> {
    let volumes = files::ensure_volumes(engine, found, version).await?;
    let planned = plan(found, version, &volumes)?;
    let Some(plan) = planned.iter().find(|plan| plan.name == name) else { return Ok(()) };
    remove(host, vec![(plan.spec.name.clone(), Vec::new())], None).await?;
    host.start(&plan.spec).await.map_err(|error| about(name, error))?;
    Ok(())
}

/// Waits until every container works, or gives the name of one that should run only once.
async fn settle(
    host: &dyn Host,
    (found, beside): (&Found, &Beside),
    version: &Version,
    known: &BTreeSet<String>,
    end: Instant,
) -> Result<Option<String>> {
    let mut good_since: Option<Instant> = None;
    let mut before: BTreeMap<&String, u32> = BTreeMap::new();
    // One that crashes again and again may be running just when the time is over.
    let mut crashed = None;
    loop {
        let mut unhealthy = None;
        let mut steady = !before.is_empty();
        for name in version.project.services.keys() {
            let container = now_at(found, beside, name);
            let state = host.state(&container).await?;
            let runs_once = |state| learn::runs_once(version, name, known.contains(name), state);
            if state.as_ref().is_some_and(runs_once) {
                return Ok(Some(name.clone()));
            }
            let now = look(host, version, name, &container).await?;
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
            return Ok(None);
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
                (None, None) => return Ok(None),
            });
        }
        sleep(LOOK_EVERY).await;
    }
}

/// Asks for a page the way Caddy does. `false` means that the port works, but is no website. Only a
/// page that nobody named may be so.
async fn page(
    host: &dyn Host,
    (found, beside): (&Found, &Beside),
    version: &Version,
    web: &Web,
    end: Instant,
) -> Result<bool> {
    let Web { service: name, port, path, .. } = web;
    let container = now_at(found, beside, name);
    let seconds = version.settings.timeout_seconds;
    let mut guess = Guess::of(version);
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_secs();
        let (wait, how) = guess.how(left);
        let command = ["sh", "-c", SCRIPT, "sh", &port.to_string(), path, &wait, how];
        let asked_at = Instant::now();
        let asked = ask_beside(host, &container, web.https, &command.map(str::to_owned)).await;
        let seen = asked.map(|output| Seen::read(&String::from_utf8_lossy(&output.out)));
        if seen.as_ref().is_ok_and(|seen| seen.status.is_some_and(|status| status < 500)) {
            return Ok(true);
        }
        look(host, version, name, &container).await?;
        if seen.as_ref().is_ok_and(|seen| guess.is_wrong(seen, *port, asked_at.elapsed(), left)) {
            return Ok(false);
        }
        if left > 0 {
            sleep(LOOK_EVERY).await;
            continue;
        }
        return Err(match (seen, host.state(&container).await?) {
            (Ok(seen), _) => Error::conflict(problem(web, &seen, seconds)),
            // Nobody can be asked beside a container that is down between two crashes.
            (Err(_), Some(state)) if !state.running => {
                about(name, explain_crash(host, &state, version.settings.memory_mb).await)
            }
            (Err(error), _) => about(name, error),
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_door_that_an_image_brings_does_not_count() {
        let state = |value: &str| ContainerState {
            labels: [(DOOR.to_owned(), value.to_owned())].into(),
            ..ContainerState::default()
        };
        assert_eq!(door(&state("")), None);
        assert_eq!(door(&state("door_1")).map(String::as_str), Some("door_1"));
    }
}
