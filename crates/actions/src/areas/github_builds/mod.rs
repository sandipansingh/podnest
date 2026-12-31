//! Apps that are built on GitHub's machines. What `web` and `engine` both need to know.
//!
//! 1. `engine` gets the code, writes a script for this one build into the deploy's [`Folder`], and
//!    starts the workflow in the repository. The deploy's job then waits, so that other builds can
//!    go on.
//! 2. The workflow calls `web`. It proves who it is with a token that GitHub signed for exactly this
//!    deploy, gets the script and the env vars, builds, and sends the image.
//! 3. `web` puts the image into the folder and wakes the job. `web` has no Docker, so `engine` looks
//!    at the image and loads it.
//!
//! GitHub can also end a build without a word, such as when the free minutes are used up. So
//! `engine` asks now and then how it goes.

#[cfg(test)]
mod tests;

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, jobs},
    kinds::{DeployState, JobState},
    queue::JobKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};

use crate::{
    Actor, Change, Cx,
    areas::{deploys::deploy_group, services::Found},
    record,
};

/// In the data folder. It holds a folder for each deploy that waits for GitHub.
pub const FOLDER: &str = "github-builds";
/// The workflow's file in `.github/workflows`.
pub const WORKFLOW: &str = "podnest.yml";
/// How long GitHub may take.
pub const WAITS_MS: i64 = 30 * 60 * 1000;

/// Where `web` and `engine` leave files for each other about one deploy.
#[derive(Clone, Debug)]
pub struct Folder(PathBuf);

impl Folder {
    /// The ID must be one from the database, because it becomes a part of the path.
    pub fn new(data_dir: &Path, deploy: &deploys::Model) -> Self {
        Self(data_dir.join(FOLDER).join(&deploy.id))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// What the workflow runs. It holds no secret.
    pub fn script(&self) -> PathBuf {
        self.0.join("build.sh")
    }

    /// Until when `engine` waits, in milliseconds. It is there once GitHub was asked.
    pub fn until(&self) -> PathBuf {
        self.0.join("until")
    }

    /// Where people can watch the build at GitHub.
    pub fn run(&self) -> PathBuf {
        self.0.join("run")
    }

    /// The finished image, a gzipped tar.
    pub fn image(&self) -> PathBuf {
        self.0.join("image.tar.gz")
    }

    /// Why GitHub could not build it.
    pub fn failure(&self) -> PathBuf {
        self.0.join("failure")
    }

    /// Whether GitHub is done, one way or the other.
    pub fn is_answered(&self) -> bool {
        self.image().exists() || self.failure().exists()
    }

    /// Removing a missing one is fine.
    pub fn remove(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// The address of a deploy for its workflow. The workflow's token must be made for exactly this
/// text, so a token for one app is worth nothing for another.
pub fn address(dashboard_domain: &str, deploy_id: &str) -> String {
    format!("https://{dashboard_domain}/api/v1/hooks/build/{deploy_id}")
}

/// Whether the deploy still waits for GitHub.
pub fn is_waiting(folder: &Folder, deploy: &deploys::Model) -> bool {
    deploy.state == DeployState::Building && folder.script().exists() && !folder.is_answered()
}

/// Puts GitHub's answer in its place and lets the deploy go on. Wake `engine` afterwards. `leave`
/// must only move a file, because no other change can happen meanwhile.
pub async fn answered(
    cx: &Cx,
    actor: &Actor,
    folder: &Folder,
    deploy_id: &str,
    event: &str,
    leave: impl FnOnce() -> std::io::Result<()>,
) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let over = || Error::conflict("This deploy does not wait for GitHub any more.");
    let deploy = deploys::Entity::find_by_id(deploy_id).one(&*tx).await?.ok_or_else(over)?;
    if !is_waiting(folder, &deploy) {
        return Err(over());
    }
    let found = Found::find_active(&*tx, &deploy.service_id).await?;
    let target = found.place.target("deploy", &deploy.id);
    record(&tx, actor, event, &target, &Change::default()).await?;
    // If the job is not there yet, `engine` is just about to save it, and looks at the folder first.
    if let Some(job) = waiting_job(&tx, &deploy).await? {
        let mut job = job.into_active_model();
        job.run_at = Set(cx.clock.now_ms());
        job.update(&*tx).await?;
    }
    leave()?;
    tx.commit().await
}

async fn waiting_job(tx: &WriteTx, deploy: &deploys::Model) -> Result<Option<jobs::Model>> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Deploy))
        .filter(jobs::Column::GroupKey.eq(deploy_group(&deploy.service_id)))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .all(&**tx)
        .await?;
    Ok(jobs.into_iter().find(|job| job.payload.0["deploy_id"] == *deploy.id))
}
