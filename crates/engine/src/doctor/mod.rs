//! Finds and fixes problems that only engine can see, because `web` has no Docker.
//!
//! engine writes what it finds to `doctor.json` next to its socket, where `web` can only read it.
//! A fix is a job. It fails with a reason for people if the problem is still there afterwards.
//!
//! **A fix must never lose anything.** None of them touches a volume of an app, a database, the
//! firewall, or something that Podnest did not make.

pub(crate) mod caddy;
mod networks;
mod space;

use std::{fs, path::Path};

use bollard::{Docker, errors::Error as DockerError, models::ContainerInspectResponse};
use podnest_actions::areas::doctor::{Fix, FixProblem};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::queue::JobKind;
use serde::Serialize;
use serde_json::json;
use tokio::sync::Mutex;

use crate::{
    Engine,
    work::{Every, Handler},
};

pub use space::free_space;

/// Written next to engine's socket.
const FILE: &str = "doctor.json";

/// The same as the finding of `GET /system/doctor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub name: String,
    pub ok: bool,
    pub message: String,
    /// What a person can do about it.
    pub fix: Option<String>,
    /// Whether Podnest can do it.
    pub can_fix: bool,
}

inventory::submit! {
    Every { name: "doctor", seconds: 60, run: |engine| Box::pin(async move { write(&engine).await }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: FixProblem::HANDLER,
        run: |engine, job, _| Box::pin(async move {
            let name = job.payload["name"].as_str().unwrap_or_default();
            let problem = Fix::find(name).ok_or_else(|| Error::not_found("fix"))?;
            let fixed = fix(&engine, problem).await;
            // Whoever waits for the job looks at the findings as soon as it is done.
            write(&engine).await?;
            fixed
        }),
    }
}

/// Looks at everything and changes nothing.
pub async fn look(engine: &Engine) -> Result<Vec<Finding>> {
    let docker = docker()?;
    Ok(vec![
        caddy::look(engine, &docker).await?,
        networks::look(engine, &docker).await?,
        networks::look_databases(engine, &docker).await?,
        networks::look_room(engine).await?,
        networks::look_unknown(engine, &docker).await?,
    ])
}

/// Fixes one problem and checks that it is gone.
pub async fn fix(engine: &Engine, problem: Fix) -> Result<()> {
    let docker = docker()?;
    let found = match problem {
        Fix::DiskSpace => return space::fix(engine).await,
        Fix::Caddy => {
            caddy::fix(engine, &docker).await?;
            caddy::look(engine, &docker).await?
        }
        Fix::Networks => {
            networks::fix(engine, &docker).await?;
            networks::look(engine, &docker).await?
        }
    };
    if found.ok {
        return Ok(());
    }
    Err(Error::conflict(format!("{} {}", found.message, found.fix.unwrap_or_default())))
}

async fn write(engine: &Engine) -> Result<()> {
    // The check and a fix may both write.
    static WRITING: Mutex<()> = Mutex::const_new(());
    let _writing = WRITING.lock().await;
    let folder = engine.config.engine_socket.parent().unwrap_or(Path::new(""));
    let found = json!({ "at": engine.cx.clock.now_ms(), "findings": look(engine).await? });
    // `web` must never read half a file.
    let new = folder.join(".doctor.json");
    fs::write(&new, found.to_string())?;
    fs::rename(&new, folder.join(FILE))?;
    Ok(())
}

fn good(name: &str, message: &str) -> Finding {
    let (name, message) = (name.to_owned(), message.to_owned());
    Finding { name, ok: true, message, fix: None, can_fix: false }
}

/// `by_hand` is what a person can do.
fn bad(name: &str, message: impl Into<String>, by_hand: &str, can_fix: bool) -> Finding {
    let (name, message) = (name.to_owned(), message.into());
    Finding { name, ok: false, message, fix: Some(by_hand.to_owned()), can_fix }
}

/// `Host` only shows apps, and Caddy is not one.
fn docker() -> Result<Docker> {
    Docker::connect_with_local_defaults().internal()
}

pub(crate) async fn inspect(
    docker: &Docker,
    container: &str,
) -> Result<Option<ContainerInspectResponse>> {
    match docker.inspect_container(container, None).await {
        Ok(found) => Ok(Some(found)),
        Err(DockerError::DockerResponseServerError { status_code: 404, .. }) => Ok(None),
        Err(error) => Err(error).internal(),
    }
}
