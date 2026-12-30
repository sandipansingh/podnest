//! Updates of Podnest itself. engine cannot replace its own container, so it only asks: it writes a
//! file next to its socket, and systemd on the server then runs `podnest-admin`, which writes how it
//! went into another file there. See install/README.md. `web` can only read that folder.

use std::{fs, io::ErrorKind, path::Path, time::Duration};

use anyhow::Context;
use podnest_actions::{Actor, areas::system::UpdatePodnest, run};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{jobs, settings},
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    values::Json,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    Engine,
    work::{Every, Handler},
};

/// Off when missing.
const AUTOMATIC: &str = "updates.automatic";
const AUTOMATIC_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The part of `update-status.json` that decides about automatic updates.
#[derive(Default, Deserialize)]
struct Status {
    state: String,
    /// The version it wanted to install. Empty if it did not get that far.
    #[serde(default)]
    tried: String,
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: UpdatePodnest::HANDLER,
        run: |engine, job, _| Box::pin(async move { ask_the_server(&engine, &job) }),
    }
}

inventory::submit! {
    Every { name: "updates.automatic", seconds: 600, run: |engine| Box::pin(async move { automatic(&engine).await }) }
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
    fs::write(&new, format!("{version}\n"))?;
    fs::rename(&new, folder.join("update-request"))?;
    Ok(())
}

/// Starts an automatic update if they are on and one is due.
async fn automatic(engine: &Engine) -> Result<()> {
    if is_due(engine).await? {
        run(&engine.cx, &Actor::system("automatic updates"), UpdatePodnest {}).await?;
    }
    Ok(())
}

async fn is_due(engine: &Engine) -> Result<bool> {
    let db = engine.cx.db.read();
    let setting = settings::Entity::find().filter(settings::Column::Key.eq(AUTOMATIC));
    let on = setting.one(db).await?.and_then(|setting| setting.value);
    if on != Some(Json(Value::Bool(true))) {
        return Ok(false);
    }
    let last = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(UpdatePodnest::HANDLER))
        .order_by_desc(jobs::Column::RunAt)
        .one(db)
        .await?;
    let before = engine.cx.clock.now_ms() - AUTOMATIC_EVERY.as_millis() as i64;
    if last.is_some_and(|last| last.run_at > before) {
        return Ok(false);
    }
    // Trying a version again that did not start would only take the dashboard away every night.
    let status = status(engine)?;
    Ok(status.state != "failed" || status.tried.is_empty())
}

fn status(engine: &Engine) -> Result<Status> {
    match fs::read(folder(engine).join("update-status.json")) {
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Status::default()),
        Err(error) => Err(error.into()),
    }
}

/// The folder of engine's socket, which the server shares.
fn folder(engine: &Engine) -> &Path {
    engine.config.engine_socket.parent().unwrap_or(Path::new(""))
}
