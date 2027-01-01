//! What matters most stays on: when a server runs out of memory, the apps that somebody chose for
//! that fall asleep, one after the other. No other app ever does. Without a choice, this asks the
//! database one small question a minute and nothing else.
//!
//! It only picks the app. `app_sleep` stops it and wakes it for the next visitor.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use futures_util::future::BoxFuture;
use podnest_actions::areas::{
    app_sleep::{asleep_apps, blocker},
    deploy_times::is_deploying,
    deploys::switch_group,
    importance::{self as area, Choice, Low, all, all_low, set_low, tell_again},
    services::Found,
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, jobs, servers, services},
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::Level;

use crate::{
    Engine,
    app_sleep::{Why, ages, is_free, sleep_soon},
    host::ServerUsage,
    monitoring::trouble,
    repair::tell::notice,
    work::Every,
};

/// Memory is low if less than a tenth is free, and less than this.
const MOST_FREE: u64 = 1024 * 1024 * 1024;
/// It must be low for so long. The same time passes before the next app, because the memory of the
/// one before is only free once it has stopped.
const LOW_FOR_MS: i64 = 3 * 60_000;
/// After a longer break between two looks nobody knows what was in between.
const BREAK_MS: i64 = 150_000;
/// An app that was just started stays on, or it would go on and off all the time.
const STAYS_MS: i64 = 10 * 60_000;
/// A team hears once in this time that an app fell asleep.
const TELL_AGAIN_MS: i64 = 24 * 60 * 60_000;
/// A server that does not answer must not hold up the others for long.
const ASK_LIMIT: Duration = Duration::from_secs(20);

inventory::submit! {
    Every {
        name: "importance",
        seconds: 60,
        run: |engine| Box::pin(async move {
            look(&engine, &measured).await
        }),
    }
}

/// Says what a server uses. Tests have numbers of their own.
pub type Read<'r> =
    dyn for<'a> Fn(&'a Engine, &'a str) -> BoxFuture<'a, Result<ServerUsage>> + Sync + 'r;

fn measured<'a>(engine: &'a Engine, server_id: &'a str) -> BoxFuture<'a, Result<ServerUsage>> {
    Box::pin(async move { engine.host(server_id).await?.server_usage().await })
}

/// Whether so little memory is free that an app has to sleep.
pub fn is_low(usage: ServerUsage) -> bool {
    let free = usage.memory_total_bytes.saturating_sub(usage.memory_used_bytes);
    free < (usage.memory_total_bytes / 10).min(MOST_FREE)
}

/// Looks once at every server with an app that may sleep. `read` says what a server uses.
pub async fn look(engine: &Engine, read: &Read<'_>) -> Result<()> {
    let db = engine.cx.db.read();
    let choices = all(db).await?;
    if choices.is_empty() {
        return Ok(());
    }
    let mut by_server: BTreeMap<String, Vec<services::Model>> = BTreeMap::new();
    let rows = services::Entity::find()
        .filter(services::Column::Id.is_in(choices.keys()))
        .filter(services::Column::DeletedAt.is_null());
    for service in rows.all(db).await? {
        by_server.entry(service.server_id.clone()).or_default().push(service);
    }
    let low = all_low(db).await?;
    // The last app with a choice is gone from there.
    for server_id in low.keys().filter(|id| !by_server.contains_key(*id)) {
        save(engine, server_id, None).await?;
    }
    for (server_id, apps) in by_server {
        let server = servers::Entity::find_by_id(&server_id).one(db).await?;
        if server.is_none_or(|server| ["waiting", "offline"].contains(&&*server.status)) {
            continue;
        }
        let looked = look_at(engine, &server_id, low.get(&server_id), read, &choices, apps).await;
        if let Err(error) = looked {
            tracing::warn!("the memory of {server_id} could not be looked after: {error}");
        }
    }
    Ok(())
}

async fn look_at(
    engine: &Engine,
    server_id: &str,
    low: Option<&Low>,
    read: &Read<'_>,
    choices: &HashMap<String, Choice>,
    apps: Vec<services::Model>,
) -> Result<()> {
    let Ok(usage) = tokio::time::timeout(ASK_LIMIT, read(engine, server_id)).await else {
        tracing::warn!("{server_id} did not say how much memory it uses");
        return Ok(());
    };
    let now = engine.cx.clock.now_ms();
    if !is_low(usage?) {
        return if low.is_some() { save(engine, server_id, None).await } else { Ok(()) };
    }
    let before = low.filter(|low| now - low.seen_ms <= BREAK_MS);
    let mut since_ms = before.map_or(now, |low| low.since_ms);
    if now - since_ms >= LOW_FOR_MS && let_one_sleep(engine, server_id, choices, apps).await? {
        since_ms = now;
    }
    save(engine, server_id, Some(Low { since_ms, seen_ms: now })).await
}

async fn save(engine: &Engine, server_id: &str, low: Option<Low>) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    set_low(&tx, server_id, low).await?;
    tx.commit().await
}

/// The app with the lowest place goes first, and of several the one that nobody visited for the
/// longest time.
async fn let_one_sleep(
    engine: &Engine,
    server_id: &str,
    choices: &HashMap<String, Choice>,
    apps: Vec<services::Model>,
) -> Result<bool> {
    let asleep = asleep_apps(engine.cx.db.read()).await?;
    let mut awake = Vec::new();
    for app in apps {
        if !asleep.contains(&app.id)
            && blocker(engine.cx.db.read(), &app).await?.is_none()
            && may_sleep(engine, &app).await?
        {
            awake.push(app);
        }
    }
    if awake.is_empty() {
        return Ok(false);
    }
    let ages = ages(engine, server_id).await?;
    awake.sort_by_key(|app| {
        // Without a file, nobody came since Caddy notes it.
        let age = ages.get(&app.id).copied().unwrap_or(i64::MAX);
        (choices.get(&app.id).map(|choice| choice.place), std::cmp::Reverse(age))
    });
    for app in awake {
        if sleep_soon(engine, server_id, &app.id, Why::LowMemory).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a person chose it, and it runs for a while by now. Asked again right before it sleeps.
pub(crate) async fn may_sleep(engine: &Engine, app: &services::Model) -> Result<bool> {
    let db = engine.cx.db.read();
    if area::of(db, &app.id).await?.is_none() {
        return Ok(false);
    }
    let live = match &app.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await?,
        None => None,
    };
    let Some(live) = live else { return Ok(false) };
    let recent = engine.cx.clock.now_ms() - STAYS_MS;
    // A visitor woke it, a person started it, or a new version took over.
    let started = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(&app.id)))
        .filter(jobs::Column::State.eq(JobState::Done))
        .filter(jobs::Column::FinishedAt.gt(recent));
    Ok(live.live_at.unwrap_or_default() <= recent
        && started.one(db).await?.is_none()
        && !is_deploying(db, &app.id).await?
        && is_free(engine, &app.id).await?)
}

/// Tells the team why its app sleeps.
pub(crate) async fn tell(engine: &Engine, app: &services::Model) -> Result<()> {
    let cx = &engine.cx;
    let server = servers::Entity::find_by_id(&app.server_id).one(cx.db.read()).await?;
    let server = server.map_or_else(|| "its server".to_owned(), |server| server.name);
    let found = Found::find(cx.db.read(), &app.id).await?;
    let tx = cx.db.begin_write().await?;
    if !tell_again(&tx, &app.id, cx.clock.now_ms(), TELL_AGAIN_MS).await? {
        return Ok(());
    }
    let notice = notice(
        engine,
        "app.memory_asleep",
        Level::Warning,
        format!("{} sleeps, because memory is low", app.name),
        format!(
            "{server} had almost no free memory for some minutes. Somebody chose that {} sleeps \
             then, so that more important apps stay on. The next visitor wakes it up. If this \
             happens again within a day, you get no new message.",
            app.name
        ),
    );
    let dashboard = engine.config.dashboard_domain.as_deref();
    let team = &found.place.project.team_id;
    trouble::tell(&tx, &*cx.clock, dashboard, team, (Some(&app.id), None), &notice).await?;
    tx.commit().await
}
