//! The engine program: its socket, its health, and the loop that looks for jobs.
//!
//! It never ends because something else is missing. Docker, the database and disk space may all
//! come back later, and `GET /health` says what it is waiting for.

use std::{
    fs::Permissions,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::Path as FilePath,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use anyhow::{Context, anyhow};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::Bytes;
use futures_util::{StreamExt, future::BoxFuture};
use podnest_actions::areas::system::OwnDomains;
use podnest_core::{Config, Error, LogLine, Result, SystemClock};
use podnest_db::{Db, entities::servers, queue, sea_orm::EntityTrait};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Notify,
    time::{Instant, sleep, timeout},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    backups::download, compose, databases::tunnel, deploy::SERVICE, host::Host, inspect,
    monitoring::Hosts, swarm,
};

/// A lost wake-up delays a job by this much at most.
const LOOK_EVERY: Duration = Duration::from_secs(3);
const RECOVER_EVERY: Duration = Duration::from_secs(10);
const RETRY_DATABASE: Duration = Duration::from_secs(2);
/// Somebody waits for the answer, so a Docker that hangs counts as unreachable.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
/// Docker kills engine 10 seconds after it asked it to stop.
const TERMINALS_END_WITHIN: Duration = Duration::from_secs(8);

/// Looks for waiting jobs and starts them. Interrupted ones were already put back. It must not wait for a job to finish, because only one
/// look runs at a time. It is called once the database is open, then every 3 seconds and right
/// after `POST /wake`.
pub type Look = Arc<dyn Fn(Db) -> BoxFuture<'static, Result<()>> + Send + Sync>;

struct Engine {
    host: Arc<dyn Host>,
    servers: Arc<dyn Hosts>,
    wake: Notify,
    /// Empty until it opens.
    database: Arc<OnceLock<Db>>,
    /// Why the database does not open, if a person can do something about it.
    problem: Mutex<Option<String>>,
    stop: CancellationToken,
}

impl Engine {
    fn problem(&self) -> MutexGuard<'_, Option<String>> {
        self.problem.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// `host` is the server Podnest runs on, and `servers` finds all of them by ID.
///
/// Runs until `stop` is canceled. Fails only if the socket cannot be opened.
pub async fn run(
    config: &Config,
    host: Arc<dyn Host>,
    servers: Arc<dyn Hosts>,
    look: Look,
    stop: CancellationToken,
) -> Result<()> {
    let socket = &config.engine_socket;
    let listener = listen(socket)
        .await
        .with_context(|| format!("could not open the socket {}", socket.display()))?;
    let tunnels = tunnel::routes(servers.clone(), stop.clone());
    let addresses = crate::tunnel::addresses::routes(servers.clone());
    let compose = compose::routes(servers.clone());
    let swarm = swarm::routes(servers.clone(), stop.clone());
    let downloads = download::routes(servers.clone(), stop.clone());
    let (database, terminals) = (Arc::new(OnceLock::new()), TaskTracker::new());
    let inspect =
        inspect::routes(servers.clone(), database.clone(), terminals.clone(), stop.clone());
    let engine = Arc::new(Engine {
        host,
        servers,
        wake: Notify::new(),
        database,
        problem: Mutex::default(),
        stop: stop.clone(),
    });
    let app = Router::new()
        .route("/health", get(health))
        .route("/servers/{server}/containers/{id}/logs", get(logs))
        .route("/own-names", get(own_names))
        .route("/wake", post(wake))
        .with_state(engine.clone())
        .merge(tunnels)
        .merge(addresses)
        .merge(compose)
        .merge(swarm)
        .merge(inspect)
        .merge(downloads);

    tracing::info!("engine listens on {}", socket.display());
    let jobs = async {
        tokio::select! {
            () = stop.cancelled() => {}
            () = look_for_jobs(&engine, &config.database_url, look) => {}
            () = inspect::end_lost_shells(&*engine.host) => {}
        }
    };
    let serve = axum::serve(listener, app).with_graceful_shutdown(stop.clone().cancelled_owned());
    let (served, ()) = tokio::join!(serve.into_future(), jobs);
    // Otherwise the shells in open terminals would go on without engine.
    terminals.close();
    if timeout(TERMINALS_END_WITHIN, terminals.wait()).await.is_err() {
        tracing::warn!("some terminals did not end in time");
    }
    std::fs::remove_file(socket).ok();
    Ok(served?)
}

async fn listen(socket: &FilePath) -> anyhow::Result<UnixListener> {
    if let Some(folder) = socket.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if UnixStream::connect(socket).await.is_ok() {
        return Err(anyhow!("another engine already uses it"));
    }
    // Left behind by a crash.
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, Permissions::from_mode(0o660))?;
    Ok(listener)
}

async fn look_for_jobs(engine: &Engine, database_url: &str, look: Look) {
    let mut said = String::new();
    let db = loop {
        match open(database_url).await {
            Ok(db) => break db,
            Err(error) => {
                *engine.problem() =
                    matches!(error, Error::Conflict { .. }).then(|| error.public_message());
                // The same reason is logged once, not every two seconds.
                let reason = error.to_string();
                if reason != said {
                    tracing::error!("the database does not open, trying again: {reason}");
                    said = reason;
                }
            }
        }
        sleep(RETRY_DATABASE).await;
    };
    engine.database.set(db.clone()).ok();
    let mut recovered: Option<Instant> = None;
    loop {
        if recovered.is_none_or(|last| last.elapsed() >= RECOVER_EVERY) {
            if let Err(error) = recover(&db).await {
                tracing::error!("could not look for interrupted jobs: {error}");
            }
            recovered = Some(Instant::now());
        }
        if let Err(error) = look(db.clone()).await {
            tracing::error!("could not look for jobs: {error}");
        }
        timeout(LOOK_EVERY, engine.wake.notified()).await.ok();
    }
}

async fn open(database_url: &str) -> Result<Db> {
    let db = Db::connect(database_url).await?;
    // The server's own row. web adds it too, but engine may start first.
    podnest_actions::seed(&db).await?;
    Ok(db)
}

/// Jobs whose worker went away: engine was killed, or the server lost power.
async fn recover(db: &Db) -> Result<()> {
    for server in servers::Entity::find().all(db.read()).await? {
        let found = queue::recover(db, &SystemClock, &server.id).await?;
        if !found.again.is_empty() {
            tracing::warn!("interrupted jobs that run again: {}", found.again.join(", "));
        }
        if !found.gave_up.is_empty() {
            tracing::error!("jobs interrupted too often: {}", found.gave_up.join(", "));
        }
    }
    Ok(())
}

/// `GET /own-names?dashboard=&apps=`. `web` has checked them and who asks.
async fn own_names(
    State(engine): State<Arc<Engine>>,
    Query(names): Query<OwnDomains>,
) -> Result<Response, inspect::Refusal> {
    Ok(Json(engine.servers.own_names(&names).await?).into_response())
}

/// 200 when engine can do its work. A full disk is still 200, because only builds wait for it.
async fn health(State(engine): State<Arc<Engine>>) -> Response {
    let disk = timeout(HEALTH_TIMEOUT, engine.host.disk()).await;
    let disk = disk.unwrap_or_else(|_| Err(anyhow!("Docker takes too long to answer").into()));
    let (code, status, message) = match disk {
        Err(error) => {
            tracing::warn!("Docker cannot be reached: {error}");
            (503, "docker_unreachable", Some("Docker does not answer. Is it running?".into()))
        }
        _ if engine.database.get().is_none() => {
            let problem = engine.problem().clone();
            let message = problem.unwrap_or_else(|| "Podnest's database does not open.".into());
            (503, "database_unreachable", Some(message))
        }
        Ok(disk) => match disk.check_room_for_build() {
            Err(error) => (200, "disk_full", Some(error.public_message())),
            Ok(()) => (200, "ok", None),
        },
    };
    let code = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(json!({ "status": status, "message": message }))).into_response()
}

async fn wake(State(engine): State<Arc<Engine>>) -> StatusCode {
    engine.wake.notify_one();
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(default)]
    since_ms: i64,
    #[serde(default)]
    follow: bool,
    /// Only this many of the newest lines. The other two then do not count.
    last: Option<u32>,
    /// Only if the container belongs to this service. For a name that a person chose, because another
    /// container can have it already.
    service_id: Option<String>,
}

/// One `LogLine` as JSON per line. If reading fails halfway, the answer is cut off.
async fn logs(
    State(engine): State<Arc<Engine>>,
    Path((server, id)): Path<(String, String)>,
    Query(query): Query<LogQuery>,
) -> Response {
    let lines = async {
        let host = engine.servers.host(&server).await?;
        let id = match &query.service_id {
            None => id,
            Some(service_id) => host
                .state(&id)
                .await?
                .filter(|state| state.labels.get(SERVICE) == Some(service_id))
                .map(|state| state.id)
                .ok_or_else(|| Error::not_found("container"))?,
        };
        match query.last {
            Some(last) => host.last_logs(&id, last).await,
            None => host.logs(&id, query.since_ms, query.follow).await,
        }
    };
    let lines = match lines.await {
        Ok(lines) => lines,
        Err(error) => return refusal(&error),
    };
    // Otherwise a person who follows a log would keep engine from stopping.
    let body = lines.map(to_json).take_until(engine.stop.clone().cancelled_owned());
    ([(header::CONTENT_TYPE, "application/x-ndjson")], Body::from_stream(body)).into_response()
}

pub(crate) fn to_json(line: Result<LogLine>) -> anyhow::Result<Bytes> {
    let mut json = serde_json::to_vec(&line?)?;
    json.push(b'\n');
    Ok(json.into())
}

/// The same shape as the errors of the public API.
pub(crate) fn refusal(error: &Error) -> Response {
    if let Error::Internal(cause) = error {
        tracing::error!("{cause:#}");
    }
    let code = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let field = if let Error::Invalid { field, .. } = error { Some(field) } else { None };
    let body = json!({
        "error": { "code": error.code(), "message": error.public_message(), "field": field }
    });
    (code, Json(body)).into_response()
}
