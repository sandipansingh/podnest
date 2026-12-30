//! Updates of Podnest itself. engine cannot replace its own container, so it only asks: it writes a
//! file next to its socket, and systemd on the server then runs `podnest-admin`, which writes how it
//! went into another file there. See install/README.md. `web` can only read that folder.

use std::{fs, io::ErrorKind, path::PathBuf, time::Duration};

use anyhow::Context;
use podnest_actions::{Actor, Cx, LOCAL_SERVER, areas::system::UpdatePodnest, run};
use podnest_core::Result;
use podnest_db::{
    entities::{jobs, settings},
    kinds::JobState,
    queue::{self, Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    values::Json,
};
use serde::Deserialize;
use serde_json::Value;

/// Off when missing.
const AUTOMATIC: &str = "updates.automatic";
const AUTOMATIC_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const WORKER: &str = "updates";

pub struct Updates {
    cx: Cx,
    folder: PathBuf,
}

/// The part of `update-status.json` that decides about automatic updates.
#[derive(Default, Deserialize)]
struct Status {
    state: String,
    /// The version it wanted to install. Empty if it did not get that far.
    #[serde(default)]
    tried: String,
}

impl Updates {
    pub fn new(cx: Cx, engine_socket: PathBuf) -> Self {
        let folder = engine_socket.parent().map(PathBuf::from).unwrap_or_default();
        Self { cx, folder }
    }

    /// Starts an automatic update if one is due, and passes on the update that waits. Call it every
    /// few seconds.
    pub async fn look(&self) -> Result<()> {
        if self.is_automatic_due().await? {
            run(&self.cx, &Actor::system("automatic updates"), UpdatePodnest {}).await?;
        }
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(UpdatePodnest::HANDLER))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .one(self.cx.db.read())
            .await?;
        if waiting.is_none() {
            return Ok(());
        }
        let (db, clock) = (&self.cx.db, &*self.cx.clock);
        let job = queue::claim(db, clock, WORKER, LOCAL_SERVER, JobKind::Update, 1).await?;
        if let Some(job) = job {
            let error = self.handle(&job).err().map(|error| {
                tracing::error!("could not ask for an update: {error}");
                "Podnest could not ask the server for the update. Run \"podnest-admin update\" there."
                    .to_owned()
            });
            queue::finish(db, clock, &job.id, WORKER, error).await?;
        }
        Ok(())
    }

    /// The job is done as soon as the server is asked, because the server then stops engine.
    pub fn handle(&self, job: &Job) -> Result<()> {
        let version = job.payload["version"].as_str().context("the job names no version")?;
        // The server reacts as soon as the file is there, so it must be complete by then.
        let (new, request) =
            (self.folder.join(".update-request"), self.folder.join("update-request"));
        fs::write(&new, format!("{version}\n"))?;
        fs::rename(&new, &request)?;
        Ok(())
    }

    async fn is_automatic_due(&self) -> Result<bool> {
        let db = self.cx.db.read();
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
        let before = self.cx.clock.now_ms() - AUTOMATIC_EVERY.as_millis() as i64;
        if last.is_some_and(|last| last.run_at > before) {
            return Ok(false);
        }
        // Trying a version again that did not start would only take the dashboard away every night.
        let status = self.status()?;
        Ok(status.state != "failed" || status.tried.is_empty())
    }

    fn status(&self) -> Result<Status> {
        match fs::read(self.folder.join("update-status.json")) {
            Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Status::default()),
            Err(error) => Err(error.into()),
        }
    }
}
