//! Runs code that nobody checked, in containers with the strictest limits of all.
//!
//! `container` says what a sandbox may do, `run` does something in one, and `tidy` ends them. Each
//! one also ends by itself, so none stays when this program is gone.

mod container;
mod run;
mod tidy;

use std::{sync::Arc, time::Duration};

use anyhow::anyhow;
use podnest_actions::areas::sandboxes::{START, SandboxRules};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::sandboxes,
    kinds::SandboxState,
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use tokio::time::timeout;

pub use tidy::tidy;

use crate::{Engine, work::Handler};

/// On the containers and networks, with the ID of the sandbox.
const SANDBOX: &str = "dev.podnest.sandbox";
/// Most of it is the download of the image.
const START_LIMIT: Duration = Duration::from_secs(600);

inventory::submit! {
    Handler {
        kind: JobKind::Sandbox,
        name: START,
        run: |engine, job, _stop| Box::pin(async move { start(engine, &job).await }),
    }
}

/// The name of its container, and of its network. The `_` in the ID keeps it apart from everything
/// that people name.
fn name_of(id: &str) -> String {
    format!("podnest-{id}")
}

async fn find(engine: &Engine, id: &str) -> Result<Option<sandboxes::Model>> {
    Ok(sandboxes::Entity::find_by_id(id).one(engine.cx.db.read()).await?)
}

/// The text for the person. The rest goes into the log.
fn reason(error: &Error, id: &str) -> String {
    if let Error::Internal(cause) = error {
        tracing::error!("the sandbox {id}: {cause:#}");
    }
    error.public_message()
}

async fn start(engine: Arc<Engine>, job: &Job) -> Result<()> {
    let id = job.payload["id"].as_str().unwrap_or_default();
    let Some(row) = find(&engine, id).await? else { return Ok(()) };
    if row.state != SandboxState::Waiting {
        return Ok(());
    }
    let made = timeout(START_LIMIT, make(&engine, &row)).await;
    let made = made.unwrap_or_else(|_| Err(Error::conflict("It took too long to start.")));
    match made {
        Ok(isolation) => {
            let now = engine.cx.clock.now_ms();
            let tx = engine.cx.db.begin_write().await?;
            let running = sandboxes::Entity::update_many()
                .col_expr(sandboxes::Column::State, Expr::value(SandboxState::Running))
                .col_expr(sandboxes::Column::Isolation, Expr::value(isolation))
                .col_expr(sandboxes::Column::StartedAt, Expr::value(now))
                .col_expr(sandboxes::Column::EndsAt, Expr::value(now + row.minutes * 60_000))
                .filter(sandboxes::Column::Id.eq(id))
                .filter(sandboxes::Column::State.eq(SandboxState::Waiting))
                .exec(&*tx)
                .await?;
            tx.commit().await?;
            if running.rows_affected == 1 {
                return Ok(());
            }
            // Somebody stopped it meanwhile.
        }
        Err(error) => end(&engine, id, &reason(&error, id)).await?,
    }
    tidy(&engine, &row.server_id).await
}

async fn make(engine: &Engine, row: &sandboxes::Model) -> Result<&'static str> {
    let rules = SandboxRules::read(engine.cx.db.read()).await?;
    let host = engine.host(&row.server_id).await?;
    let [docker, long] = host.for_sandboxes().await?;
    // What an interrupted start left behind.
    container::remove(&docker, &row.id).await?;
    let runtimes = container::Runtimes::of(&docker).await?;
    let gvisor = runtimes.gvisor;
    if rules.only_gvisor && !gvisor {
        return Err(Error::conflict("This server has no gVisor, and sandboxes must have it here."));
    }
    let image = container::take_image(engine, &*host, &docker, &row.image).await?;
    if row.internet {
        let subnet = container::make_network(engine, &docker, &row.id).await?;
        host.pull_image(crate::host::HELPER_IMAGE).await?;
        container::check_firewall(&long, &runtimes, &row.id, &subnet).await?;
        if gvisor {
            container::hold_network(&docker, &runtimes, row).await?;
        }
    }
    container::start(&docker, row, &image, &runtimes).await?;
    Ok(if gvisor { "gvisor" } else { "container" })
}

/// Nothing more starts in it. `tidy` removes the container.
async fn end(engine: &Engine, id: &str, why: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    sandboxes::Entity::update_many()
        .col_expr(sandboxes::Column::State, Expr::value(SandboxState::Ending))
        .col_expr(sandboxes::Column::Message, Expr::value(why))
        .filter(sandboxes::Column::Id.eq(id))
        .filter(sandboxes::Column::State.is_in([SandboxState::Waiting, SandboxState::Running]))
        .exec(&*tx)
        .await?;
    tx.commit().await
}

fn docker_error(error: bollard::errors::Error) -> Error {
    Error::Internal(anyhow!(error).context("Docker, for a sandbox"))
}

fn is_missing(error: &bollard::errors::Error) -> bool {
    use bollard::errors::Error::DockerResponseServerError;
    matches!(error, DockerResponseServerError { status_code: 404, .. })
}
