//! Stops apps that nobody visits, and starts them for the next visitor. Only for apps where
//! somebody switched it on. Without any, nothing of this runs.
//!
//! Three things belong together: the row "asleep" in the database, the file that makes Caddy ask
//! `web`, and the containers. Falling asleep goes in this order, so that no visitor comes to an app
//! that is just stopping, and waking up goes the other way round. If engine ends in between,
//! `repair` brings the containers and the file to what the row says.

mod caddy;

use std::{collections::HashMap, time::Duration};

use podnest_actions::areas::{
    app_sleep::{
        WAKE, all, asleep_apps, blocker, count_again, forget, is_asleep, of, set_asleep, wake,
        wakeable,
    },
    backups::is_going_back,
    deploys::{is_stopped, switch_group},
    moves::is_moving,
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, jobs, services},
    kinds::JobState,
    queue::{Job, JobKind, NewJob, enqueue},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde_json::json;
use tokio::time::sleep;

pub(crate) use caddy::{VISITS, add_logs, logging, steps};

use crate::{
    Engine, backups, compose, deploy, importance as low_memory,
    routes::name_of,
    sites,
    work::{Every, Handler},
};

const SLEEP: &str = "app_sleep.sleep";
/// A request that Caddy let through a moment ago is seen after this.
const ON_ITS_WAY: Duration = Duration::from_millis(500);

inventory::submit! {
    Every { name: "app_sleep", seconds: 60, run: |engine| Box::pin(async move { look(&engine).await }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: SLEEP,
        run: |engine, job, _| Box::pin(async move {
            let why = if job.payload["low_memory"] == true { Why::LowMemory } else { Why::Quiet };
            fall_asleep(&engine, service_id(&job)?, why).await
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Wake,
        name: WAKE,
        run: |engine, job, _| Box::pin(async move { wake_up(&engine, &job).await }),
    }
}

/// Why an app falls asleep.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// Nobody visited it for the time that was chosen.
    Quiet,
    /// Its server runs out of memory, see `importance`.
    LowMemory,
}

fn service_id(job: &Job) -> Result<&str> {
    job.payload["service_id"].as_str().ok_or_else(|| Error::not_found("service"))
}

/// Finds the apps that may fall asleep now, and those that sleep but should not.
async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let may = all(db).await?;
    let asleep = asleep_apps(db).await?;
    if may.is_empty() && asleep.is_empty() {
        return Ok(());
    }
    let ids = may.keys().chain(&asleep);
    let rows = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let rows: HashMap<String, services::Model> =
        rows.into_iter().map(|row| (row.id.clone(), row)).collect();
    // They were deleted for good.
    for id in may.keys().chain(&asleep).filter(|id| !rows.contains_key(*id)) {
        let tx = engine.cx.db.begin_write().await?;
        forget(&tx, id).await?;
        tx.commit().await?;
    }
    let wakeable = if asleep.is_empty() { asleep.clone() } else { wakeable(db).await? };
    // By server, because one question to its Caddy is enough for all.
    let mut quiet: HashMap<String, Vec<String>> = HashMap::new();
    for (id, service) in rows {
        if service.deleted_at.is_some() {
            continue;
        }
        let blocked = blocker(db, &service).await?.is_some();
        if asleep.contains(&id) {
            // It got a scheduled job or a port meanwhile, for example.
            if blocked || !wakeable.contains(&id) {
                wake(&engine.cx, &service).await?;
            }
        } else if !blocked && is_due(engine, &service).await? {
            quiet.entry(service.server_id).or_default().push(id);
        }
    }
    for (server_id, ids) in quiet {
        let ages = match ages(engine, &server_id).await {
            Ok(ages) => ages,
            Err(error) => {
                tracing::warn!("nobody knows who visits the apps on {server_id}: {error}");
                continue;
            }
        };
        for id in ids {
            if let Some(sleep) = may.get(&id)
                && ages.get(&id).is_some_and(|age| *age >= ms(sleep.after_minutes))
            {
                sleep_soon(engine, &server_id, &id, Why::Quiet).await?;
            }
        }
    }
    Ok(())
}

fn ms(minutes: u32) -> i64 {
    i64::from(minutes) * 60_000
}

/// Whether the live version runs long enough by now. Saves the question to Caddy for most.
async fn is_due(engine: &Engine, service: &services::Model) -> Result<bool> {
    let db = engine.cx.db.read();
    let Some(sleep) = of(db, &service.id).await? else { return Ok(false) };
    let live = match &service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await?,
        None => None,
    };
    let Some(live) = live else { return Ok(false) };
    let since = sleep.since_ms.max(live.live_at.unwrap_or_default());
    Ok(engine.cx.clock.now_ms() - since >= ms(sleep.after_minutes)
        && is_free(engine, &service.id).await?)
}

/// Whether it runs, and nothing else is done with it now.
pub(crate) async fn is_free(engine: &Engine, id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    Ok(!is_stopped(db, id).await?
        && !is_going_back(db, id).await?
        && !is_moving(db, id).await?
        && !backups::is_restoring(db, id).await?)
}

/// How long nobody visited, by service. Caddy's own clock counts, because it wrote the files.
pub(crate) async fn ages(engine: &Engine, server_id: &str) -> Result<HashMap<String, i64>> {
    const SCRIPT: &str = r#"cd "$1" 2>/dev/null || exit 0
now=$(date +%s)
for file in *; do [ ! -f "$file" ] || echo "$file $((now - $(stat -c %Y "$file")))"; done"#;
    let command = ["sh", "-c", SCRIPT, "sh", VISITS].map(str::to_owned).into();
    let (code, said) = engine.caddy(server_id).await?.run(command).await?;
    if code != 0 {
        return Err(Error::conflict(format!("Caddy's container said: {said}")));
    }
    let one = |line: &str| {
        let (id, seconds) = line.split_once(' ')?;
        Some((id.to_owned(), seconds.trim().parse::<i64>().ok()? * 1000))
    };
    Ok(said.lines().filter_map(one).collect())
}

/// Whether nobody visited for the whole time, and nobody is there now. If Caddy cannot tell, the
/// error keeps the app awake.
async fn is_quiet(engine: &Engine, service: &services::Model) -> Result<bool> {
    let Some(sleep) = of(engine.cx.db.read(), &service.id).await? else { return Ok(false) };
    let age = ages(engine, &service.server_id).await?.get(&service.id).copied();
    if age.is_none_or(|age| age < ms(sleep.after_minutes)) {
        return Ok(false);
    }
    Ok(visitors(engine, service).await? == Some(0))
}

/// How many requests are open now. `None` if it has no address, so that nobody could wake it.
pub(crate) async fn visitors(engine: &Engine, service: &services::Model) -> Result<Option<u64>> {
    // A visit is written down when it ends, and a WebSocket can stay open for hours.
    let sites = sites::of(engine, &service.server_id).await?;
    let ours = |site: &&crate::routes::Site| {
        site.sleep.as_ref().is_some_and(|sleep| sleep.service_id == service.id)
    };
    // At a path of another app's domain, it has a name of its own there.
    let hosts: Vec<String> = sites.iter().filter(ours).map(name_of).collect();
    let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
    if hosts.is_empty() {
        return Ok(None);
    }
    let caddy = engine.caddy(&service.server_id).await?;
    caddy.open_requests(&hosts).await.map(Some)
}

/// Whether the app may fall asleep for this reason right now.
async fn may_sleep(engine: &Engine, service: &services::Model, why: Why) -> Result<bool> {
    match why {
        Why::Quiet => Ok(is_due(engine, service).await? && is_quiet(engine, service).await?),
        Why::LowMemory => Ok(low_memory::may_sleep(engine, service).await?
            && visitors(engine, service).await? == Some(0)),
    }
}

/// Returns false if something else happens to the app.
pub(crate) async fn sleep_soon(
    engine: &Engine,
    server_id: &str,
    id: &str,
    why: Why,
) -> Result<bool> {
    let group = switch_group(id);
    let tx = engine.cx.db.begin_write().await?;
    // Whatever else happens to the app goes first. The next look is in a minute.
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(&group))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    if open.one(&*tx).await?.is_some() {
        return Ok(false);
    }
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({
            "handler": SLEEP, "service_id": id, "low_memory": why == Why::LowMemory
        }),
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms: engine.cx.clock.now_ms(),
    };
    enqueue(&tx, job).await?;
    tx.commit().await?;
    Ok(true)
}

async fn fall_asleep(engine: &Engine, id: &str, why: Why) -> Result<()> {
    let db = engine.cx.db.read();
    let service = match Found::find_active(db, id).await {
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?.service,
    };
    // A deploy, a backup or a move works on it now.
    let Some(_held) = compose::try_lock(id) else { return Ok(()) };
    let host = engine.host(&service.server_id).await?;
    // After a crash in the middle it sleeps already, and only its containers may still run.
    if !is_asleep(db, id).await? {
        if blocker(db, &service).await?.is_some() || !may_sleep(engine, &service, why).await? {
            return Ok(());
        }
        let tx = engine.cx.db.begin_write().await?;
        let now = services::Entity::find_by_id(id).one(&*tx).await?;
        if now.is_none_or(|now| now.live_deploy_id != service.live_deploy_id) {
            return Ok(());
        }
        set_asleep(&tx, id, true).await?;
        tx.commit().await?;
        // From here on, visitors wait at Caddy. Whoever was faster is still with the app.
        let quiet = async {
            engine.apply_routes(&service.server_id).await?;
            sleep(ON_ITS_WAY).await;
            match why {
                Why::Quiet => is_quiet(engine, &service).await,
                Why::LowMemory => Ok(visitors(engine, &service).await? == Some(0)),
            }
        };
        let quiet = quiet.await;
        if !matches!(quiet, Ok(true)) {
            let tx = engine.cx.db.begin_write().await?;
            set_asleep(&tx, id, false).await?;
            tx.commit().await?;
            engine.apply_routes(&service.server_id).await?;
            return quiet.map(drop);
        }
    }
    let Some(live) = &service.live_deploy_id else { return Ok(()) };
    let row = deploy::find(engine, live).await?;
    deploy::stop_version(&*host, &row).await?;
    tracing::info!("{id} sleeps until somebody visits it");
    if why == Why::LowMemory { low_memory::tell(engine, &service).await } else { Ok(()) }
}

async fn wake_up(engine: &Engine, job: &Job) -> Result<()> {
    let id = service_id(job)?;
    let db = engine.cx.db.read();
    let service = match Found::find_active(db, id).await {
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?.service,
    };
    if !is_asleep(db, id).await? {
        return Ok(());
    }
    if compose::try_lock(id).is_none() || is_going_back(db, id).await? {
        return deploy::wake_again_later(engine, job).await;
    }
    // First, so that from here on it counts as an app that has to run: if it cannot start, `repair`
    // goes on trying and the team gets an alert, as for every other app.
    let tx = engine.cx.db.begin_write().await?;
    set_asleep(&tx, id, false).await?;
    count_again(&tx, id, engine.cx.clock.now_ms()).await?;
    tx.commit().await?;
    let woken = match &service.live_deploy_id {
        Some(live) if !is_stopped(db, id).await? => tokio::select! {
            woken = deploy::wake(engine, live, "wake up") => woken.map(drop),
            waits = deploy::person_waits(engine, id) => waits,
            // It goes on starting, and `repair` cares for it from here on.
            () = sleep(deploy::LONGEST_WAKE) => {
                tracing::warn!("{id} takes long to wake up, so nobody waits for it any more");
                Ok(())
            }
        },
        _ => Ok(()),
    };
    if let Some(live) = &service.live_deploy_id {
        let (host, row) =
            (engine.host(&service.server_id).await?, deploy::find(engine, live).await?);
        // The way back stops every version once, and this one may have started right after that.
        if is_going_back(db, id).await? {
            deploy::stop_version(&*host, &row).await?;
        } else {
            deploy::stop_if_off(engine, &*host, &row).await?;
        }
    }
    engine.apply_routes(&service.server_id).await?;
    woken
}
