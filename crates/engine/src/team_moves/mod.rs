//! Cleans up a project before it goes to another team, while it still belongs to the old one.
//!
//! `team_moves.move` looks at the rows and refuses as long as something is left. So a row here is
//! only changed after Docker has done the work, and a job that broke off is simply started again.

mod networks;
mod versions;

use std::time::Duration;

use podnest_actions::{
    Action,
    areas::team_moves::{PrepareMove, networks_to_renew, versions_to_remove},
};
use podnest_core::{Error, Result};
use podnest_db::{entities::projects, queue::JobKind, sea_orm::EntityTrait};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::{Engine, work::Handler};

const LONGEST: Duration = Duration::from_secs(15 * 60);

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: PrepareMove::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let text = |name: &str| job.payload[name].as_str().unwrap_or_default().to_owned();
            prepare(&engine, &text("project_id"), &text("team_id"), &stop).await
        }),
    }
}

/// Removes the earlier versions that hold values of the old team, and gives each environment that
/// reaches the server's private network another one that does not.
///
/// It can be interrupted and called again. All teams share the few places for such jobs, so it ends
/// after a while, also when a server answers slowly.
pub async fn prepare(
    engine: &Engine,
    project_id: &str,
    new_team: &str,
    stop: &CancellationToken,
) -> Result<()> {
    let db = engine.cx.db.read();
    let project = projects::Entity::find_by_id(project_id).one(db).await?;
    // Deleted, or moved, meanwhile.
    if project.is_none_or(|one| one.deleted_at.is_some() || one.team_id == new_team) {
        return Ok(());
    }
    let end = Instant::now() + LONGEST;
    let versions = async {
        for version in versions_to_remove(&engine.cx, db, project_id).await? {
            go_on(stop, end)?;
            versions::remove(engine, &version).await?;
        }
        Ok(())
    };
    // One that was not finished still has its row, so the next try removes it.
    timeout_at(end, versions).await.unwrap_or_else(|_| Err(too_long()))?;
    for environment in networks_to_renew(db, project_id, new_team).await? {
        go_on(stop, end)?;
        // It is never cut off in the middle, because everything would be without a network. It has
        // limits of its own.
        networks::renew(engine, &environment).await?;
    }
    Ok(())
}

/// Fails if another worker has the job now, or if there is no time left.
fn go_on(stop: &CancellationToken, end: Instant) -> Result<()> {
    if stop.is_cancelled() {
        return Err(Error::conflict("It was stopped."));
    }
    if Instant::now() > end { Err(too_long()) } else { Ok(()) }
}

fn too_long() -> Error {
    Error::conflict("It is not finished after 15 minutes. Prepare the project again to go on.")
}
