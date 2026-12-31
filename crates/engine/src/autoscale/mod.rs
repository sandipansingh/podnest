//! Runs more copies of an app while it is busy, and fewer again when it is quiet, between the lowest
//! and the highest number in its settings. `decide.rs` says when.
//!
//! Caddy knows all copies that there can be from the start, and leaves out those that do not answer
//! its check. So a change of the number does not touch its config, and costs no request. One that
//! goes gets no new visitors first, and stops once the others had time to end.
//!
//! Without an app that asks for this, it is one question to the database and keeps nothing.

mod decide;

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use podnest_actions::areas::{
    autoscale::{Choice, choice, choose},
    backups::is_going_back,
    deploys::is_stopped,
    moves::is_moving,
    services::{self as area, AppSettings, Found, most_copies},
    spread::{copies_of, is_single},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::ServiceKind,
    sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait,
        sea_query::{Alias, Expr, ExprTrait as _},
    },
};
use tokio::time::{Instant, timeout};

use self::decide::{App, Next};
use crate::{
    Engine, backups, compose,
    deploy::{self, GRACE_MS, copies},
    host::{ContainerUsage, Host},
    spread::CLOSED,
    work::Every,
};

const ANSWER: Duration = Duration::from_secs(20);
/// What a server keeps free for everything else.
const SPARE_BYTES: u64 = 256 * 1024 * 1024;

inventory::submit! {
    Every { name: "autoscale", seconds: 15, run: |engine| Box::pin(async move { look(&engine).await }) }
}

/// What the last looks saw, by the ID of the service. Empty while no app asks for this.
pub(crate) type Memory = tokio::sync::Mutex<HashMap<String, App>>;

/// Looks once at every app whose number of copies may change.
pub async fn look(engine: &Engine) -> Result<()> {
    // Held to the end, so that two looks never do the same twice.
    let mut memory = engine.memory.autoscale.lock().await;
    let rows = asking(engine).await?;
    if rows.is_empty() {
        // `clear` would keep the memory.
        *memory = HashMap::new();
        return Ok(());
    }
    memory.retain(|id, _| rows.iter().any(|row| row.service_id == *id));
    let mut servers: BTreeMap<String, Vec<(Found, deploys::Model)>> = BTreeMap::new();
    for row in rows {
        // It may be in the bin since then.
        let Ok(found) = Found::find_active(engine.cx.db.read(), &row.service_id).await else {
            continue;
        };
        servers.entry(found.service.server_id.clone()).or_default().push((found, row));
    }
    for (server_id, apps) in servers {
        let usage = async { engine.host(&server_id).await?.usage().await };
        let usage = match timeout(ANSWER, usage).await {
            Ok(Ok(usage)) => usage,
            // It is away, or the next look works again.
            _ => {
                tracing::warn!("the copies on {server_id} could not be measured");
                continue;
            }
        };
        let at = Instant::now();
        for (found, row) in apps {
            let app = memory.entry(row.service_id.clone()).or_default();
            if let Err(error) = follow(engine, &found, &row, &usage, at, app).await {
                tracing::warn!("the number of copies of {} stays: {error}", row.service_id);
            }
        }
    }
    Ok(())
}

/// The live versions that allow it.
async fn asking(engine: &Engine) -> Result<Vec<deploys::Model>> {
    let live = services::Entity::find()
        .select_only()
        .column(services::Column::LiveDeployId)
        .filter(services::Column::Kind.eq(ServiceKind::App))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null());
    let settings = Expr::col(deploys::Column::Settings).cast_as(Alias::new("text"));
    let mut rows = deploys::Entity::find()
        .filter(deploys::Column::Id.in_subquery(live.into_query()))
        .filter(settings.like("%\"most_copies\"%"))
        .all(engine.cx.db.read())
        .await?;
    rows.retain(|row| most_copies(&row.settings.0) > area::copies(&row.settings.0));
    Ok(rows)
}

/// Whether somebody else changes the containers of this app now, or nothing may run.
async fn is_taken(engine: &Engine, id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    Ok(is_stopped(db, id).await?
        || is_going_back(db, id).await?
        || backups::is_restoring(db, id).await?
        || is_moving(db, id).await?
        // Their settings are newer than this version, and both work only with a fixed number.
        || is_single(db, id).await?
        || !copies_of(db, id).await?.is_empty()
        || deploy::is_busy(engine, id).await?)
}

async fn follow(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    usage: &[ContainerUsage],
    at: Instant,
    app: &mut App,
) -> Result<()> {
    let id = &row.service_id;
    if is_taken(engine, id).await? {
        app.forget();
        return Ok(());
    }
    let wanted = copies::wanted(engine, row).await?;
    if app.deploy_id != row.id {
        // The marks are from before a restart of engine, or this version was live before.
        *app = App::new(row.id.clone());
        mark(engine, found, "rm -f", &wanted).await?;
    }
    let of_app = |usage: &&ContainerUsage| usage.labels.get(deploy::DEPLOY) == Some(&row.id);
    let running: Vec<_> = usage.iter().filter(of_app).collect();
    let host = engine.host(&found.service.server_id).await?;
    end_surplus(engine, &*host, found, row, &wanted, &running, app).await?;

    let working: Vec<_> = running.into_iter().filter(|one| wanted.contains(&one.name)).collect();
    let cpu = working.iter().map(|one| (one.id.clone(), one.cpu_total_ns)).collect();
    let Some(milli) = app.measure(cpu, at) else { return Ok(()) };
    let settings = AppSettings::read(&row.settings.0)?;
    let percent = milli * 100 / Ord::max(settings.cpu_milli.unwrap_or(1000), 1);
    let now = engine.cx.clock.now_ms();
    let count = wanted.len() as u16;
    match app.decide(percent, count, settings.copies, most_copies(&row.settings.0), now) {
        Next::Stay => Ok(()),
        Next::To(fewer) if fewer < count => {
            tracing::info!("{id} is quiet, so it goes from {count} to {fewer} copies");
            save(engine, id, fewer, None).await
        }
        Next::To(more) => {
            let used = working.iter().map(|one| one.memory_bytes).max().unwrap_or_default();
            let server = host.server_usage().await?;
            let free = server.memory_total_bytes.saturating_sub(server.memory_used_bytes);
            let room = free.saturating_sub(SPARE_BYTES) / Ord::max(used, 1);
            let fit = Ord::min(count.saturating_add(room.try_into().unwrap_or(u16::MAX)), more);
            if fit == count {
                let problem = "It is busy, but the server has too little free memory for more.";
                return save(engine, id, count, Some(problem.to_owned())).await;
            }
            tracing::info!("{id} is busy, so it goes from {count} to {fit} copies");
            grow(engine, &*host, found, row, count, fit).await
        }
    }
}

/// Starts more copies. They get visitors when they answer, so nobody waits for them here.
async fn grow(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    from: u16,
    to: u16,
) -> Result<()> {
    let id = &row.service_id;
    let Some(held) = compose::try_lock(id) else { return Ok(()) };
    // Whoever had it may have changed everything.
    let now = Found::find_active(engine.cx.db.read(), id).await?.service;
    if now.live_deploy_id.as_ref() != Some(&row.id)
        || now.server_id != found.service.server_id
        || is_taken(engine, id).await?
    {
        return Ok(());
    }
    save(engine, id, to, None).await?;
    let wanted = copies::wanted(engine, row).await?;
    let started = async {
        let missing = copies::missing(host, &wanted).await?;
        mark(engine, found, "rm -f", &missing).await?;
        deploy::start_these(engine, found, row, &missing, &held).await
    };
    let Err(error) = started.await else { return Ok(()) };
    let more: Vec<_> = (from + 1..=to).map(|copy| copies::name(&row.id, copy)).collect();
    copies::remove(host, &more).await.ok();
    let why = format!("It is busy, but no more could start: {}", error.public_message());
    save(engine, id, from, Some(why)).await?;
    Err(error)
}

/// Takes the visitors away from copies that are too many, and removes them a little later.
async fn end_surplus(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    wanted: &[String],
    running: &[&ContainerUsage],
    app: &mut App,
) -> Result<()> {
    let now = engine.cx.clock.now_ms();
    let back: Vec<_> = app.closing.keys().filter(|name| wanted.contains(name)).cloned().collect();
    mark(engine, found, "rm -f", &back).await?;
    app.closing.retain(|name, _| !wanted.contains(name));
    let surplus = running.iter().map(|one| &one.name).filter(|name| !wanted.contains(name));
    let (ends, new): (Vec<_>, Vec<_>) =
        surplus.cloned().partition(|name| app.closing.contains_key(name));
    mark(engine, found, "touch", &new).await?;
    app.closing.extend(new.into_iter().map(|name| (name, now)));

    let ends: Vec<_> =
        ends.into_iter().filter(|name| now - app.closing[name] >= GRACE_MS).collect();
    if ends.is_empty() {
        return Ok(());
    }
    let Some(_held) = compose::try_lock(&row.service_id) else { return Ok(()) };
    for name in ends {
        if let Some(state) = host.state(&name).await? {
            deploy::stop_container(engine, host, &state).await?;
            host.remove(&name).await?;
        }
        mark(engine, found, "rm -f", std::slice::from_ref(&name)).await?;
        app.closing.remove(&name);
    }
    Ok(())
}

/// Caddy sends no new visitors to a copy while there is a file with its name.
async fn mark(engine: &Engine, found: &Found, how: &str, names: &[String]) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let script = format!("mkdir -p {CLOSED} && cd {CLOSED} && {how} -- \"$@\"");
    let mut command = vec!["sh".to_owned(), "-c".to_owned(), script, "sh".to_owned()];
    command.extend(names.iter().cloned());
    match engine.caddy(&found.service.server_id).await?.run(command).await? {
        (0, _) => Ok(()),
        (_, said) => Err(Error::conflict(format!("Caddy could not be told: {}", said.trim()))),
    }
}

async fn save(engine: &Engine, id: &str, copies: u16, problem: Option<String>) -> Result<()> {
    let old = choice(engine.cx.db.read(), id).await?;
    if old.is_some_and(|old| old.copies == copies && old.problem == problem) {
        return Ok(());
    }
    let new = Choice { copies, at_ms: engine.cx.clock.now_ms(), problem };
    let tx = engine.cx.db.begin_write().await?;
    choose(&tx, id, &new).await?;
    tx.commit().await
}
