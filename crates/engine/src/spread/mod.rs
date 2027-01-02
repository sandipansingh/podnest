//! One app on several servers. `share.rs` says how its visitors reach the copies, and here the
//! copies are started, looked after and removed.
//!
//! The app's own server is in charge: it builds, checks, receives the visitors and runs a copy
//! itself. A deploy goes live when all servers that answer run the new version. One that is away
//! gets it when it is back, and until then Caddy sends nobody there.

pub(crate) mod front;
mod share;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use futures_util::future::join_all;
use podnest_actions::areas::{
    backups::{is_going_back, refuse_while_going_back},
    deploys::{hidden_of_deploy, is_stopped, switch_group},
    moves,
    servers::{OFFLINE, WAITING},
    services::{self as area, AppSettings, Found, Reach},
    spread::{
        CopyState, HANDLER, LEAVE, State, all, ask, copies_of, forget_keys, has_volumes, keys,
        leave_after, save_states, states,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, jobs, servers, services},
    kinds::JobState,
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

pub(crate) use share::{CLOSED, SHARED, add_certificate};
pub use share::{Shared, Shares, Way, WayIn, address_of};

use crate::{
    Engine, deploy,
    host::{ContainerState, ENVIRONMENT, Host},
    network::network_name,
    servers::processor::check_same,
    sites,
    work::{Every, Handler},
};

const COPY_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// How long a server may take to say that it is there.
const ANSWER: Duration = Duration::from_secs(20);
/// A copy that does not work is not started again and again.
const TRY_AGAIN_MS: i64 = 10 * 60 * 1000;
/// A server that is away may still run what should leave it.
const LEAVE_AGAIN_MS: i64 = 5 * 60 * 1000;

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: HANDLER,
        run: |engine, job, stop| Box::pin(async move { settle(&engine, &job, &stop).await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: LEAVE,
        run: |engine, job, _| Box::pin(async move { leave(&engine, &job).await }),
    }
}

inventory::submit! {
    Every { name: "spread", seconds: 30, run: |engine| Box::pin(async move { look(&engine).await }) }
}

/// What the Caddy of a server has to know about copies.
pub(crate) async fn of(engine: &Engine, server_id: &str) -> Result<Shares> {
    let db = engine.cx.db.read();
    let copies = all(db).await?;
    let mut live = sites::live(engine, server_id).await?;
    let mut by_service: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (service, server) in &copies {
        by_service.entry(service).or_default().insert(server);
    }
    live.retain(|(service, row)| {
        let several = area::most_copies(&row.settings.0) > 1;
        // Without visitors, there is nobody to share.
        (several || by_service.contains_key(&*service.id)) && Reach::lets_visitors_in(service, row)
    });
    if copies.is_empty() && live.is_empty() {
        return Ok(Shares::default());
    }
    let mut keys = keys(&engine.cx, db).await?;
    let mut environments = BTreeSet::new();
    for (service_id, _) in copies.iter().filter(|(_, server)| server == server_id) {
        if let Ok(found) = Found::find_active(db, service_id).await {
            environments.insert(found.service.environment_id);
        }
    }
    let own = keys.remove(server_id).filter(|_| !environments.is_empty());
    let own = own.map(|key| WayIn { key, environments });
    let mut shares = Shares { own, ..Default::default() };

    let ids = live.iter().map(|(service, _)| &service.id);
    // One that moved away from this server is still served here, but it has no copies here.
    let mine: BTreeSet<String> = services::Entity::find()
        .filter(services::Column::Id.is_in(ids))
        .filter(services::Column::ServerId.eq(server_id))
        .all(db)
        .await?
        .into_iter()
        .map(|service| service.id)
        .collect();
    let mut used = BTreeSet::new();
    for (service, row) in live {
        let there = by_service.get(&*service.id).filter(|_| mine.contains(&service.id));
        let there: Vec<&str> = there.into_iter().flatten().copied().collect();
        // Also those that only run while it is busy: Caddy leaves them out as long as they do not
        // answer.
        let copies = match there.is_empty() {
            true => area::most_copies(&row.settings.0),
            false => area::copies(&row.settings.0),
        };
        if copies == 1 && there.is_empty() {
            continue;
        }
        used.extend(there.iter().copied());
        let numbers = there.iter().filter_map(|id| Some(keys.get(*id)?.number)).collect();
        let health_path = AppSettings::read(&row.settings.0)?.health_path;
        let mut address = address_of(&service.id);
        while shares.shared.values().any(|other| other.address == address) {
            address = address_of(&address.to_string());
        }
        shares.shared.insert(row.id, Shared { address, numbers, copies, health_path });
    }
    let rows = servers::Entity::find().filter(servers::Column::Id.is_in(used)).all(db).await?;
    for server in rows {
        let (Some(host), Some(key)) = (server.host, keys.remove(&server.id)) else { continue };
        let address = engine.servers.front(&host);
        shares.ways.push(Way { address, key });
    }
    shares.ways.sort_by_key(|way| way.key.number);
    Ok(shares)
}

/// The copies that a server should run, each with its live deploy, as `sites::live` returns them.
/// Those of stopped apps are left out.
pub(crate) async fn live_on(
    engine: &Engine,
    server_id: &str,
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let db = engine.cx.db.read();
    let mut found = Vec::new();
    for (service_id, _) in all(db).await?.into_iter().filter(|(_, server)| server == server_id) {
        let Ok(here) = Found::find_active(db, &service_id).await else { continue };
        let Some(live) = here.service.live_deploy_id.clone() else { continue };
        if is_stopped(db, &service_id).await? {
            continue;
        }
        let row = deploy::find(engine, &live).await?;
        found.push((services::Model { server_id: server_id.to_owned(), ..here.service }, row));
    }
    Ok(found)
}

/// Whether a server runs a copy of an app.
pub(crate) async fn is_on(engine: &Engine, service_id: &str, server_id: &str) -> Result<bool> {
    let copies = copies_of(engine.cx.db.read(), service_id).await?;
    Ok(copies.iter().any(|copy| copy == server_id))
}

/// Starts a new version on the other servers, before it goes live. It fails if the version does not
/// work on one of them. A server that does not answer is left out.
pub(crate) async fn start(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    log: &deploy::log::Writer,
    stop: &CancellationToken,
) -> Result<()> {
    let copies = there(engine, &found.service.id).await?;
    if copies.is_empty() {
        return Ok(());
    }
    if area::only_jobs(&row.settings.0) {
        return Err(Error::conflict(
            "An app that only has scheduled jobs runs on one server. Take it back to one server \
             first.",
        ));
    }
    if has_volumes(engine.cx.db.read(), &found.service.id).await? {
        return Err(Error::conflict(
            "This app keeps data in a volume, so it cannot run on several servers. Take it back \
             to one server first.",
        ));
    }
    let names: Vec<&str> = copies.iter().map(|server| &*server.name).collect();
    log.say(&format!("Starting it on {} too", names.join(", "))).await;
    let work = copies.iter().map(|server| start_on(engine, found, row, server, log));
    let all = async { join_all(work).await.into_iter().collect::<Result<Vec<()>>>().map(drop) };
    deploy::until(stop, all).await
}

async fn start_on(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    server: &servers::Model,
    log: &deploy::log::Writer,
) -> Result<()> {
    let name = &server.name;
    match copy(engine, found, row, server).await {
        Ok(None) => log.say(&format!("It answers on {name}")).await,
        Ok(Some(_)) => {
            log.say(&format!("{name} does not answer. It gets this version when it is back")).await;
        }
        Err(error) => {
            return Err(Error::conflict(format!("On {name}: {}", error.public_message())));
        }
    }
    Ok(())
}

/// Starts an earlier version where its image still is, so that all of these servers take visitors at
/// once. The job that follows does the rest, because going back should not wait for a slow copy.
pub(crate) async fn wake(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<()> {
    let copies = in_reach(engine, &found.service.id).await?;
    let work = copies.iter().map(|server| wake_on(engine, found, row, server));
    for error in join_all(work).await.into_iter().filter_map(Result::err) {
        tracing::warn!("{} does not run on all of its servers yet: {error}", row.id);
    }
    Ok(())
}

async fn wake_on(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    server: &servers::Model,
) -> Result<()> {
    let image = row.image.as_deref().unwrap_or_default();
    if engine.host(&server.id).await?.image_id(image).await?.is_some() {
        copy(engine, found, row, server).await?;
    }
    Ok(())
}

/// Makes a version run and answer on one more server. `Some` holds why the server is away.
async fn copy(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    server: &servers::Model,
) -> Result<Option<String>> {
    if [OFFLINE, WAITING].contains(&&*server.status) {
        return Ok(Some("The server does not answer.".to_owned()));
    }
    let host = engine.host(&server.id).await?;
    // It has no volumes, so all of them run.
    let names = deploy::copies::least(row);
    let mut missing = Vec::new();
    let result = async {
        missing = away(&*host, found, &names).await?;
        if !missing.is_empty() {
            let gone =
                || Error::conflict("This version has no image any more. Deploy it again first.");
            let image = row.image.as_deref().ok_or_else(gone)?;
            if host.image_id(image).await?.is_none() {
                let here = engine.host(&found.service.server_id).await?;
                check_same(&*here, &*host, "So this app cannot run on both.").await?;
                host.disk().await?.check_room_for_build()?;
                let copy = async { host.load_image(here.save_image(image).await?).await };
                let slow = |_| Error::conflict("Copying the image took more than an hour.");
                let copy = engine.checking.besides(&row.id, timeout(COPY_TIMEOUT, copy));
                copy.await.map_err(slow)??;
            }
            // The image may have taken a while.
            refuse_while_going_back(engine.cx.db.read(), &row.service_id).await?;
            let mut found = found.clone();
            found.service.server_id.clone_from(&server.id);
            deploy::start_copy(engine, &found, row, &missing).await?;
        }
        engine.checking.during(&row.id, deploy::check::check_all(&*host, row, &names)).await
    }
    .await;
    match result {
        Ok(()) => Ok(None),
        Err(error) if answers(&*host).await => {
            // It would crash again and again.
            deploy::copies::remove(&*host, &missing).await?;
            Err(error)
        }
        Err(error) => Ok(Some(error.public_message())),
    }
}

/// Whether a copy runs in the network of its environment, where visitors are sent. After a move to
/// another environment, it has to be made again.
fn works(found: &Found, state: &ContainerState) -> bool {
    state.running && state.labels.get(ENVIRONMENT) == Some(&found.service.environment_id)
}

/// Those of these containers that are not where visitors are sent.
async fn away(host: &dyn Host, found: &Found, names: &[String]) -> Result<Vec<String>> {
    let mut away = Vec::new();
    for name in names {
        if !host.state(name).await?.is_some_and(|state| works(found, &state)) {
            away.push(name.clone());
        }
    }
    Ok(away)
}

async fn answers(host: &dyn Host) -> bool {
    matches!(timeout(ANSWER, host.disk()).await, Ok(Ok(_)))
}

/// The servers with a copy of an app.
async fn there(engine: &Engine, service_id: &str) -> Result<Vec<servers::Model>> {
    let db = engine.cx.db.read();
    let ids = copies_of(db, service_id).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(servers::Entity::find().filter(servers::Column::Id.is_in(ids)).all(db).await?)
}

/// Brings the copies to where their app is, after it moved to another environment or was started.
pub(crate) async fn follow(engine: &Engine, found: &Found) -> Result<()> {
    if copies_of(engine.cx.db.read(), &found.service.id).await?.is_empty() {
        return Ok(());
    }
    let tx = engine.cx.db.begin_write().await?;
    ask(&engine.cx, &tx, &found.service).await?;
    tx.commit().await
}

/// Brings all copies of an app to its live version, and visitors to them.
async fn settle(engine: &Engine, job: &Job, stop: &CancellationToken) -> Result<()> {
    let service_id = job.payload["service_id"].as_str().unwrap_or_default();
    let Ok(found) = Found::find_active(engine.cx.db.read(), service_id).await else {
        return Ok(());
    };
    let copies = there(engine, service_id).await?;
    let mut seen = BTreeMap::new();
    let stopped = is_off(engine.cx.db.read(), service_id).await?;
    let live = match &found.service.live_deploy_id {
        Some(live) if !stopped => Some(deploy::find(engine, live).await?),
        _ => None,
    };
    if let Some(row) = &live {
        let work = join_all(copies.iter().map(|server| copy(engine, &found, row, server)));
        let results = deploy::until(stop, async { Ok(work.await) }).await?;
        for (server, result) in copies.iter().zip(results) {
            let (state, problem) = match result {
                Ok(None) => (State::Running, None),
                Ok(Some(reason)) => (State::Away, Some(reason)),
                Err(error) => {
                    // The reason can hold what the app printed.
                    let hidden = hidden_of_deploy(&engine.cx, &row.id).await?;
                    (State::Failed, Some(hidden.hide(&error.public_message())))
                }
            };
            seen.insert(server.id.clone(), saw(engine, row, state, problem));
        }
    }
    // The way in first, and then those who use it.
    for server in &copies {
        if seen.get(&server.id).is_some_and(|seen| seen.state != State::Away)
            && let Err(error) = engine.apply_routes(&server.id).await
        {
            tracing::warn!("the Caddy of {} does not know about copies yet: {error}", server.name);
        }
    }
    engine.apply_routes(&found.service.server_id).await?;
    if let Some(row) = &live {
        for server in &copies {
            if seen.get(&server.id).is_some_and(|seen| seen.state == State::Running)
                && let Err(problem) = way(engine, &found, row, server).await?
            {
                seen.insert(server.id.clone(), saw(engine, row, State::Failed, Some(problem)));
            }
        }
    }
    let tx = engine.cx.db.begin_write().await?;
    save_states(&tx, service_id, &seen).await?;
    tx.commit().await
}

/// Whether no copy may run now: a person stopped the app, or it goes back with its database, and
/// nothing may write to that meanwhile.
async fn is_off(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(is_stopped(db, service_id).await? || is_going_back(db, service_id).await?)
}

fn saw(engine: &Engine, row: &deploys::Model, state: State, problem: Option<String>) -> CopyState {
    let (deploy_id, seen_at) = (row.id.clone(), engine.cx.clock.now_ms());
    CopyState { state, problem, deploy_id, seen_at }
}

/// Asks a copy whether it works, in the way that its visitors take. The inner error is for people.
async fn way(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    server: &servers::Model,
) -> Result<std::result::Result<(), String>> {
    let db = engine.cx.db.read();
    let keys = keys(&engine.cx, db).await?;
    let Some(key) = keys.get(&server.id) else {
        return Ok(Err("Choose the servers of this app again.".to_owned()));
    };
    let network = network_name(&found.service.environment_id);
    let to = format!("{}: {}.{network}:{}", share::TO, row.id, deploy::port(row));
    let path = AppSettings::read(&row.settings.0)?.health_path;
    let check = format!("{}: 1", share::CHECK);
    let caddy = engine.caddy(&found.service.server_id).await?;
    let asks = (1..=area::copies(&row.settings.0)).map(async |copy| {
        let url = format!("http://127.0.0.1:{}{path}", share::port(key.number, copy));
        let command =
            ["wget", "-q", "-O", "/dev/null", "-T", "8", "--header", &to, "--header", &check, &url];
        let (code, answer) = caddy.run(command.map(str::to_owned).to_vec()).await?;
        Ok((code != 0).then_some(answer))
    });
    // At the same time, because each may take 8 seconds.
    let said: Result<Vec<_>> = join_all(asks).await.into_iter().collect();
    let Some(said) = said?.into_iter().flatten().next() else { return Ok(Ok(())) };
    let host = server.host.as_deref().unwrap_or_default();
    Ok(Err(if said.contains(" 503") {
        format!("The app answers {path} with an error there.")
    } else {
        format!(
            "Visitors cannot be sent there, because port 443 of {host} does not answer the app's \
             own server. Open this port in the firewall of {}.",
            server.name
        )
    }))
}

/// Looks at every copy, and has those started that are missing.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let services: BTreeSet<String> = all(db).await?.into_iter().map(|(id, _)| id).collect();
    for service_id in services {
        // The others still need their turn.
        if let Err(error) = look_at(engine, &service_id).await {
            tracing::warn!("the copies of {service_id} were not looked at: {error}");
        }
    }
    Ok(())
}

async fn look_at(engine: &Engine, service_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    let Ok(found) = Found::find_active(db, service_id).await else { return Ok(()) };
    let Some(live) = &found.service.live_deploy_id else { return Ok(()) };
    if is_off(db, service_id).await? {
        return Ok(());
    }
    let (row, before) = (deploy::find(engine, live).await?, states(db, service_id).await?);
    let copies = there(engine, service_id).await?;
    let now = engine.cx.clock.now_ms();
    let looks =
        copies.iter().map(|server| look_on(engine, &found, &row, server, before.get(&server.id)));
    let (mut seen, mut missing) = (BTreeMap::new(), false);
    for (server, (state, starts)) in copies.iter().zip(join_all(looks).await) {
        missing |= starts;
        if let Some(state) = state {
            seen.insert(server.id.clone(), state);
        }
    }

    let tx = engine.cx.db.begin_write().await?;
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&*tx)
        .await?;
    let settles = open.iter().any(|job| {
        job.payload.0["handler"] == HANDLER || job.state == JobState::Running || job.run_at <= now
    });
    let current = Found::find_active(&*tx, service_id).await;
    let same = current.is_ok_and(|now| now.service.live_deploy_id == found.service.live_deploy_id);
    // Whoever works on this app now knows better.
    if settles || !same || is_off(&*tx, service_id).await? {
        return Ok(());
    }
    if missing {
        ask(&engine.cx, &tx, &found.service).await?;
    }
    let same = |(id, new): (&String, &CopyState)| {
        before.get(id).is_some_and(|old| (old.state, &old.problem) == (new.state, &new.problem))
    };
    if seen.len() != before.len() || !seen.iter().all(same) {
        save_states(&tx, service_id, &seen).await?;
    }
    tx.commit().await
}

/// How a copy is now, and whether it has to be started.
async fn look_on(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    server: &servers::Model,
    old: Option<&CopyState>,
) -> (Option<CopyState>, bool) {
    let names = deploy::copies::least(row);
    let missing = async { away(&*engine.host(&server.id).await?, found, &names).await };
    match timeout(ANSWER, missing).await {
        Ok(Ok(missing)) if missing.is_empty() => {
            match way(engine, found, row, server).await {
                Ok(Ok(())) => (Some(saw(engine, row, State::Running, None)), false),
                Ok(Err(problem)) => (Some(saw(engine, row, State::Failed, Some(problem))), false),
                // The app's own server is away, so nothing is known about this one.
                Err(_) => (old.cloned(), false),
            }
        }
        Ok(Ok(_)) => {
            let now = engine.cx.clock.now_ms();
            let tried = old.is_some_and(|old| {
                old.state == State::Failed
                    && old.deploy_id == row.id
                    && now - old.seen_at < TRY_AGAIN_MS
            });
            (old.cloned(), !tried)
        }
        _ => {
            let reason = Some("The server does not answer.".to_owned());
            (Some(saw(engine, row, State::Away, reason)), false)
        }
    }
}

/// Stops a version on the other servers.
pub(crate) async fn sleep(engine: &Engine, row: &deploys::Model) -> Result<()> {
    let copies = in_reach(engine, &row.service_id).await?;
    warn(join_all(copies.iter().map(|server| sleep_on(engine, server, row))).await);
    Ok(())
}

async fn sleep_on(engine: &Engine, server: &servers::Model, row: &deploys::Model) -> Result<()> {
    deploy::stop_version(&*engine.host(&server.id).await?, row).await.map(drop)
}

/// Removes versions and their images from the other servers.
pub(crate) async fn remove(
    engine: &Engine,
    service_id: &str,
    rows: &[deploys::Model],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let copies = in_reach(engine, service_id).await?;
    warn(join_all(copies.iter().map(|server| remove_from(engine, &server.id, rows))).await);
    Ok(())
}

async fn remove_from(engine: &Engine, server_id: &str, rows: &[deploys::Model]) -> Result<()> {
    let host = engine.host(server_id).await?;
    for row in rows {
        deploy::copies::remove(&*host, &deploy::copies::names(row)).await?;
        host.remove_image(&deploy::image_name(row)).await?;
    }
    Ok(())
}

async fn in_reach(engine: &Engine, service_id: &str) -> Result<Vec<servers::Model>> {
    let mut copies = there(engine, service_id).await?;
    copies.retain(|server| ![OFFLINE, WAITING].contains(&&*server.status));
    Ok(copies)
}

/// Repair stops what stays.
fn warn(results: Vec<Result<()>>) {
    for error in results.into_iter().filter_map(Result::err) {
        tracing::warn!("an old version stays on another server for now: {error}");
    }
}

/// Removes an app from servers that have no copy of it any more, after the last visitors.
async fn leave(engine: &Engine, job: &Job) -> Result<()> {
    let service_id = job.payload["service_id"].as_str().unwrap_or_default();
    let left: Vec<String> = serde_json::from_value(job.payload["left"].clone()).unwrap_or_default();
    let db = engine.cx.db.read();
    let find = async || services::Entity::find_by_id(service_id).one(db).await;
    let rows =
        deploys::Entity::find().filter(deploys::Column::ServiceId.eq(service_id)).all(db).await?;
    // Nobody may be sent there any more.
    if let Some(service) = find().await?
        && let Err(error) = engine.apply_routes(&service.server_id).await
    {
        tracing::warn!("{service_id} may still get visitors on a server it leaves: {error}");
    }
    let now = engine.cx.clock.now_ms();
    let mut stays = Vec::new();
    for server_id in left {
        // A move there cannot start or end between the look and the removal.
        let _moving = engine.moving.read().await;
        // It may have come back meanwhile, as a copy or as the app's own server.
        let own = find().await?.is_some_and(|service| service.server_id == server_id);
        if own || is_on(engine, service_id, &server_id).await? {
            continue;
        }
        // The app moved away from this server, and visitors still come there for a while.
        let moved = moves::left(db, service_id).await?;
        let moved = moved.iter().find(|moved| moved.server_id == server_id && moved.until_ms > now);
        if let Some(moved) = moved {
            stays.push((server_id, moved.until_ms));
            continue;
        }
        let gone = async {
            remove_from(engine, &server_id, &rows).await?;
            engine.apply_routes(&server_id).await
        };
        if let Err(error) = gone.await {
            tracing::warn!("{service_id} stays on {server_id} for now: {error}");
            // One that was removed from Podnest is not ours any more.
            if servers::Entity::find_by_id(&server_id).one(db).await?.is_some() {
                stays.push((server_id, now + LEAVE_AGAIN_MS));
            }
        }
    }
    let tx = engine.cx.db.begin_write().await?;
    let service = services::Entity::find_by_id(service_id).one(&*tx).await?;
    for (server_id, again) in stays {
        if let Some(service) = &service {
            leave_after(&tx, service, &[server_id], again).await?;
        }
    }
    forget_keys(&tx).await?;
    tx.commit().await
}
