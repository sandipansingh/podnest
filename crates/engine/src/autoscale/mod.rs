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
    sync::{Arc, PoisonError},
    time::Duration,
};

use futures_util::future::{BoxFuture, join_all};
use podnest_actions::areas::{
    app_sleep::is_asleep,
    autoscale::{Choice, choice, choose},
    backups::is_going_back,
    deploys::is_stopped,
    moves::is_moving,
    services::{self as area, AppSettings, Found, most_copies},
    spread::{copies_of, is_single},
};
use podnest_core::{Error, OrInternal as _, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::ServiceKind,
    sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait,
        sea_query::{Alias, Expr, ExprTrait as _},
    },
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    task::JoinHandle,
    time::{Instant, timeout},
};

use self::decide::{App, Next, fit};
use crate::{
    Engine, backups, compose,
    deploy::{self, GRACE_MS, copies},
    host::{ContainerUsage, Host},
    spread::CLOSED,
    work::Every,
};

const ANSWER: Duration = Duration::from_secs(20);
/// For all apps on one server in one look.
const LONGEST: Duration = Duration::from_secs(2 * 60);

inventory::submit! {
    Every {
        name: "autoscale",
        seconds: 15,
        run: |engine| Box::pin(async move { start(&engine).await.map(drop) }),
    }
}

/// What the last looks saw on each server, by its ID. Empty while no app asks for this.
pub(crate) type Memory = Mutex<HashMap<String, Arc<Mutex<Apps>>>>;
/// By the ID of the service.
type Apps = HashMap<String, App>;

/// Like `start`, and waits until all servers are done.
#[doc(hidden)]
pub async fn look(engine: &Arc<Engine>) -> Result<()> {
    for server in start(engine).await? {
        server.await.internal()?;
    }
    Ok(())
}

/// Looks once at every app whose number of copies may change. Each server has a look of its own, and
/// nobody waits for it: a team has full rights on its server, so it can make it as slow as it likes.
pub async fn start(engine: &Arc<Engine>) -> Result<Vec<JoinHandle<()>>> {
    let mut servers: BTreeMap<String, Vec<(Found, deploys::Model)>> = BTreeMap::new();
    for row in asking(engine).await? {
        // It may be in the bin since then.
        let Ok(found) = Found::find_active(engine.cx.db.read(), &row.service_id).await else {
            continue;
        };
        servers.entry(found.service.server_id.clone()).or_default().push((found, row));
    }
    let mut memory = engine.memory.autoscale.lock().await;
    // Another look still works with those that somebody else holds.
    memory.retain(|id, apps| servers.contains_key(id) || Arc::strong_count(apps) > 1);
    if memory.is_empty() {
        // `retain` keeps the memory.
        *memory = HashMap::new();
    }
    let mut looks = Vec::new();
    for (server_id, apps) in servers {
        // So that two looks never do the same twice.
        let Ok(seen) = memory.entry(server_id.clone()).or_default().clone().try_lock_owned() else {
            tracing::warn!("{server_id} is slow, so its copies wait for the next look");
            continue;
        };
        looks.push(tokio::spawn(look_on(engine.clone(), server_id, apps, seen)));
    }
    Ok(looks)
}

async fn look_on(
    engine: Arc<Engine>,
    server_id: String,
    apps: Vec<(Found, deploys::Model)>,
    mut seen: OwnedMutexGuard<Apps>,
) {
    let usage = async { engine.host(&server_id).await?.usage().await };
    let Ok(Ok(usage)) = timeout(ANSWER, usage).await else {
        // It is away, or the next look works again.
        return tracing::warn!("the copies on {server_id} could not be measured");
    };
    let at = Instant::now();
    let now = engine.cx.clock.now_ms();
    seen.retain(|id, _| apps.iter().any(|(_, row)| row.service_id == *id));
    for (_, row) in &apps {
        seen.entry(row.service_id.clone()).or_default();
    }
    let mut seen: HashMap<&String, &mut App> = seen.iter_mut().collect();
    let turns = apps.iter().filter_map(|(found, row)| {
        let app = seen.remove(&row.service_id)?;
        let team = found.place.project.team_id.clone();
        Some(Turn { team, last_ms: app.looked_ms, item: (found, row, app) })
    });
    let promised = std::sync::Mutex::new(0);
    let all = take_turns(turns.collect(), |(found, row, app)| {
        let (engine, usage, promised) = (&engine, &usage, &promised);
        Box::pin(async move {
            app.looked_ms = now;
            if let Err(error) = follow(engine, found, row, usage, at, app, promised).await {
                tracing::warn!("the number of copies of {} stays: {error}", row.service_id);
            }
        })
    });
    if timeout(LONGEST, all).await.is_err() {
        tracing::warn!("{server_id} is slow, so the next look goes on with its copies");
    }
}

struct Turn<T> {
    team: String,
    /// When it had its last turn.
    last_ms: i64,
    item: T,
}

/// The teams work beside each other, so none can use up the time of another. In a team, the one that
/// waited longest comes first, because the time may not be enough for all.
async fn take_turns<'a, T>(mut turns: Vec<Turn<T>>, work: impl Fn(T) -> BoxFuture<'a, ()>) {
    turns.sort_by_key(|turn| turn.last_ms);
    let mut teams: BTreeMap<String, Vec<T>> = BTreeMap::new();
    for turn in turns {
        teams.entry(turn.team).or_default().push(turn.item);
    }
    let work = &work;
    join_all(teams.into_values().map(|items| async move {
        for item in items {
            work(item).await;
        }
    }))
    .await;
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

/// Whether nothing of this app may start now.
async fn is_resting(engine: &Engine, id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    let service = services::Entity::find_by_id(id).one(db).await?;
    Ok(service.is_none_or(|service| service.deleted_at.is_some())
        || is_stopped(db, id).await?
        || is_asleep(db, id).await?
        || is_going_back(db, id).await?
        || backups::is_restoring(db, id).await?
        || is_moving(db, id).await?)
}

/// Whether the app has a fixed number of copies, although its live version says otherwise: its
/// settings are newer.
async fn is_fixed(engine: &Engine, id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    Ok(is_single(db, id).await? || !copies_of(db, id).await?.is_empty())
}

async fn follow(
    engine: &Arc<Engine>,
    found: &Found,
    row: &deploys::Model,
    usage: &[ContainerUsage],
    at: Instant,
    app: &mut App,
    promised: &std::sync::Mutex<u64>,
) -> Result<()> {
    let id = &row.service_id;
    if is_resting(engine, id).await? || deploy::is_busy(engine, id).await? {
        app.forget();
        return Ok(());
    }
    let wanted = copies::wanted(engine, row).await?;
    if app.deploy_id != row.id {
        // The marks are from before a restart of engine, or this version was live before.
        *app = App::new(row.id.clone(), app.looked_ms);
        mark(engine, found, "rm -f", &wanted).await?;
    }
    let of_app = |usage: &&ContainerUsage| usage.labels.get(deploy::DEPLOY) == Some(&row.id);
    let running: Vec<_> = usage.iter().filter(of_app).collect();
    let host = engine.host(&found.service.server_id).await?;
    end_surplus(engine, &*host, found, row, &wanted, &running, app).await?;
    if is_fixed(engine, id).await? {
        app.forget();
        return Ok(());
    }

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
            let fit = {
                let mut promised = promised.lock().unwrap_or_else(PoisonError::into_inner);
                let fit = fit(count, more, used, free, *promised);
                *promised += u64::from(fit - count) * used;
                fit
            };
            if fit == count {
                let problem = "It is busy, but the server has too little free memory for more.";
                return save(engine, id, count, Some(problem.to_owned())).await;
            }
            tracing::info!("{id} is busy, so it goes from {count} to {fit} copies");
            // It ends what it began, also when this look is over.
            let work =
                grow(engine.clone(), found.service.server_id.clone(), row.clone(), count, fit);
            tokio::spawn(work).await.internal()?
        }
    }
}

/// Starts more copies. They get visitors when they answer, so nobody waits for them here.
async fn grow(
    engine: Arc<Engine>,
    server_id: String,
    row: deploys::Model,
    from: u16,
    to: u16,
) -> Result<()> {
    let (engine, id) = (&*engine, &row.service_id);
    let Some(held) = compose::try_lock(id) else { return Ok(()) };
    // Whoever had it may have changed everything, also the environment.
    let found = Found::find_active(engine.cx.db.read(), id).await?;
    if found.service.live_deploy_id.as_ref() != Some(&row.id)
        || found.service.server_id != server_id
        || is_resting(engine, id).await?
        || is_fixed(engine, id).await?
        || deploy::is_busy(engine, id).await?
    {
        return Ok(());
    }
    let host = engine.host(&server_id).await?;
    save(engine, id, to, None).await?;
    let started = async {
        let wanted = copies::wanted(engine, &row).await?;
        let missing = copies::missing(&*host, &wanted).await?;
        mark(engine, &found, "rm -f", &missing).await?;
        deploy::start_these(engine, &found, &row, &missing, &held).await?;
        // Who stops the app does not wait for this, and did not see those that came after that.
        is_resting(engine, id).await
    };
    let (problem, result) = match started.await {
        Ok(false) => return Ok(()),
        Ok(true) => (None, Ok(())),
        Err(error) => {
            let why = error.public_message();
            (Some(format!("It is busy, but no more could start: {why}")), Err(error))
        }
    };
    // Also those that may run although the answer about them was lost.
    let more: Vec<_> = (from + 1..=to).map(|copy| copies::name(&row.id, copy)).collect();
    let removed = copies::remove(&*host, &more).await;
    save(engine, id, from, problem).await?;
    result.and(removed)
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
    let surplus = running.iter().map(|one| &one.name);
    let new: Vec<_> = surplus
        .filter(|name| !wanted.contains(name) && !app.closing.contains_key(*name))
        .cloned()
        .collect();
    mark(engine, found, "touch", &new).await?;
    app.closing.extend(new.into_iter().map(|name| (name, now)));

    // Also one that stopped, but could not be removed.
    let ends =
        app.closing.iter().filter(|(_, since)| now - *since >= GRACE_MS).map(|(name, _)| name);
    let ends: Vec<String> = ends.cloned().collect();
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

#[cfg(test)]
mod tests {
    use tokio::time::sleep;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_slow_team_takes_no_time_from_others_and_who_waited_longest_comes_first() {
        let turn = |team: &str, last_ms, item| Turn { team: team.to_owned(), last_ms, item };
        let turns = vec![
            turn("slow", 30, ("new", 60)),
            turn("slow", 10, ("old", 60)),
            turn("slow", 20, ("middle", 60)),
            turn("the other", 99, ("other", 1)),
        ];
        let had = std::sync::Mutex::new(Vec::new());
        let all = take_turns(turns, |(name, seconds)| {
            let had = &had;
            Box::pin(async move {
                had.lock().unwrap().push(name);
                sleep(Duration::from_secs(seconds)).await;
            })
        });
        // The one that had no turn is the first next time.
        assert!(timeout(Duration::from_secs(100), all).await.is_err());
        assert_eq!(had.into_inner().unwrap(), ["old", "other", "middle"]);
    }
}
