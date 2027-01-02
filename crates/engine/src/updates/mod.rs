//! Updates of Podnest itself. engine cannot replace its own container, so it only asks: it writes a
//! file next to its socket, and systemd on the server then runs `podnest-admin`, which writes how it
//! went into another file there. See install/README.md. `web` can only read that folder.

mod newest;

use std::{fs, io::ErrorKind, path::Path, time::Duration};

use anyhow::Context;
use podnest_actions::{
    Actor,
    areas::{notifications, system::UpdatePodnest},
    instance_team, run,
};
use podnest_core::{Error, Result, is_newer, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, settings},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::OnConflict,
    },
    values::Json,
};
use podnest_integrations::notifications::{Level, Notice};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Engine,
    work::{Every, Handler},
};

/// Off when missing.
const AUTOMATIC: &str = "updates.automatic";
const AUTOMATIC_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether to ask for the newest version once a day. Off when missing.
const LOOK: &str = "updates.look";
/// The newest version, and when it was asked for: `{"version": "0.2.0", "at": 1}`. `web` shows it.
const NEWEST: &str = "updates.newest";
/// The version that the first team was told about last.
const TOLD_READY: &str = "updates.told_ready";
const READY: &str = "server.update_ready";
const IMAGE: &str = "ghcr.io/sandipansingh/podnest";

/// The version whose failed update the first team was told about last.
const TOLD: &str = "updates.told_failed";
const FAILED: &str = "server.update_failed";

/// What `update-status.json` says about the last update that engine asked for.
#[derive(Deserialize)]
struct Status {
    state: String,
    /// The version it wanted to install. Empty if it did not get that far.
    #[serde(default)]
    tried: String,
    #[serde(default)]
    message: String,
    /// In seconds.
    #[serde(default)]
    at: i64,
    /// Somebody went back to an older version, which only stops at `failed`. Nothing failed.
    #[serde(default)]
    went_back: bool,
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: UpdatePodnest::HANDLER,
        run: |engine, job, _| Box::pin(async move { ask_the_server(&engine, &job) }),
    }
}

inventory::submit! {
    Every { name: "updates.automatic", seconds: 600, run: |engine| Box::pin(async move {
        tell_failure(&engine).await?;
        automatic(&engine).await
    }) }
}

// On its own, because a registry can take long to answer.
inventory::submit! {
    Every { name: "updates.look", seconds: 600, run: |engine| Box::pin(async move { look(&engine).await }) }
}

/// The job is done as soon as the server is asked, because the server then stops engine.
fn ask_the_server(engine: &Engine, job: &Job) -> Result<()> {
    write_request(engine, job).map_err(|error| {
        tracing::error!("could not ask for an update: {error:#}");
        Error::conflict(
            "Podnest could not ask the server for the update. Run \"podnest-admin update\" there.",
        )
    })
}

fn write_request(engine: &Engine, job: &Job) -> anyhow::Result<()> {
    let version = job.payload["version"].as_str().context("the job names no version")?;
    // The server reacts as soon as the file is there, so it must be complete by then.
    let folder = folder(engine);
    let new = folder.join(".update-request");
    let automatic = if job.payload["automatic"] == true { "automatic\n" } else { "" };
    fs::write(&new, format!("{version}\n{automatic}"))?;
    fs::rename(&new, folder.join("update-request"))?;
    Ok(())
}

/// Starts an automatic update if they are on and one is due.
async fn automatic(engine: &Engine) -> Result<()> {
    if is_due(engine).await? {
        let update = UpdatePodnest { automatic: true };
        run(&engine.cx, &Actor::system("automatic updates"), update).await?;
    }
    Ok(())
}

async fn is_due(engine: &Engine) -> Result<bool> {
    let db = engine.cx.db.read();
    if setting(engine, AUTOMATIC).await? != Some(Value::Bool(true)) {
        return Ok(false);
    }
    let last = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(UpdatePodnest::HANDLER))
        .order_by_desc(jobs::Column::RunAt)
        .one(db)
        .await?;
    let before = engine.cx.clock.now_ms() - AUTOMATIC_EVERY.as_millis() as i64;
    // A version that did not start is no reason to stop: the server remembers it and leaves it out.
    Ok(last.is_none_or(|last| last.run_at <= before))
}

/// Tells the first team about a failed update, once for each version. Without a version it was
/// only a download that failed, and the next one may work.
async fn tell_failure(engine: &Engine) -> Result<()> {
    let cx = &engine.cx;
    let Some(status) = status(engine)?.filter(|status| status.state == "failed") else {
        return Ok(());
    };
    let now = cx.clock.now_ms();
    // It may be over: an older Podnest does not clear this file after an update on the server itself.
    let is_old = now - status.at * 1000 > AUTOMATIC_EVERY.as_millis() as i64;
    let running = env!("CARGO_PKG_VERSION");
    let runs_now = status.tried == running || is_newer(running, &status.tried);
    let tried = Value::String(status.tried.clone());
    if status.tried.is_empty()
        || status.went_back
        || is_old
        || runs_now
        || setting(engine, TOLD).await?.as_ref() == Some(&tried)
    {
        return Ok(());
    }
    let title = format!("The update of Podnest to {} failed", status.tried);
    tell(engine, (TOLD, tried), (FAILED, Level::Error), title, status.message).await
}

/// Asks for the newest version if that is switched on and a day is over.
async fn look(engine: &Engine) -> Result<()> {
    if setting(engine, LOOK).await? != Some(Value::Bool(true)) {
        return Ok(());
    }
    let now = engine.cx.clock.now_ms();
    let before = setting(engine, NEWEST).await?.unwrap_or_default();
    if before["at"].as_i64().is_some_and(|at| now - at < AUTOMATIC_EVERY.as_millis() as i64) {
        return Ok(());
    }
    let image = engine.own_image.get().cloned().or_else(|| std::env::var("PODNEST_IMAGE").ok());
    let image = format!("{}:latest", image.as_deref().unwrap_or(IMAGE));
    let found = match newest::newest(&image).await {
        // What is no version is not shown to anybody.
        Ok(found) if is_newer(&found, "0.0.0") => Value::String(found),
        Ok(_) => before["version"].clone(),
        // The server may be offline. It asks again the next day.
        Err(error) => {
            tracing::warn!("could not ask for the newest version: {}", error.public_message());
            before["version"].clone()
        }
    };
    let tx = engine.cx.db.begin_write().await?;
    save(&tx, NEWEST, json!({ "version": found, "at": now })).await?;
    tx.commit().await?;

    let running = env!("CARGO_PKG_VERSION");
    let Some(version) = found.as_str().filter(|version| is_newer(version, running)) else {
        return Ok(());
    };
    // Automatic updates install it by themselves, and tell if that fails.
    if setting(engine, AUTOMATIC).await? == Some(Value::Bool(true))
        || setting(engine, TOLD_READY).await?.as_ref() == Some(&found)
    {
        return Ok(());
    }
    let title = format!("Podnest {version} is out");
    let text = format!(
        "This server runs {running}. Update it in the settings, or with \"podnest-admin update\" \
         on the server. Your sites keep running."
    );
    tell(engine, (TOLD_READY, found.clone()), (READY, Level::Info), title, text).await
}

/// Sends a message to the first team, and notes in the same step what it was told.
async fn tell(
    engine: &Engine,
    told: (&str, Value),
    (event, level): (&str, Level),
    title: String,
    text: String,
) -> Result<()> {
    let cx = &engine.cx;
    let team = match instance_team(cx.db.read()).await {
        Ok(team) => team,
        // Podnest is not set up yet.
        Err(Error::Conflict { .. }) => return Ok(()),
        Err(error) => return Err(error),
    };
    let dashboard = engine.config.dashboard_domain.as_deref();
    let notice = Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: Vec::new(),
        url: dashboard.map(|domain| format!("https://{domain}/settings/updates")),
        at_ms: cx.clock.now_ms(),
    };
    let tx = cx.db.begin_write().await?;
    save(&tx, told.0, told.1).await?;
    notifications::send(&tx, &*cx.clock, &team, &notice).await?;
    tx.commit().await
}

async fn save(tx: &WriteTx, key: &str, value: Value) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key.to_owned()),
        value: Set(Some(Json(value))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn setting(engine: &Engine, key: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key));
    let row = row.one(engine.cx.db.read()).await?;
    Ok(row.and_then(|row| row.value).map(|value| value.0))
}

/// `None` if there was no update yet, or the file cannot be understood.
fn status(engine: &Engine) -> Result<Option<Status>> {
    match fs::read(folder(engine).join("update-status.json")) {
        Ok(text) => Ok(serde_json::from_slice(&text).ok()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The folder of engine's socket, which the server shares.
fn folder(engine: &Engine) -> &Path {
    engine.config.engine_socket.parent().unwrap_or(Path::new(""))
}
