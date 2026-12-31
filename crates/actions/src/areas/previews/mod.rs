//! A copy of an app for each pull request, in an environment of its own.
//!
//! A pull request from the same repository gets the app's env vars and is deployed on every push,
//! like the app itself. One from another repository, a fork, may be anybody's code. Its copy gets
//! no env vars, and [`CreateDeploy`] refuses every commit that no person approved.
//!
//! [`CreateDeploy`]: crate::areas::deploys::CreateDeploy

mod actions;
mod state;
#[cfg(test)]
mod tests;

use podnest_core::{Error, Result};
use podnest_db::{
    entities::{connections, previews, sources},
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};

use crate::{Actor, Cx, areas::services::Found, run};

pub use actions::{ApprovePreview, ClosePreview, PreviewsState, SetPreviews, UpdatePreview};
pub use state::{CLEAN, Details, all_details, clean_later, forget_lost, is_fork, is_on};
pub(crate) use state::{check_commit, open_copies};

/// How many previews one app may have at once, because each needs memory. As many more pull
/// requests from other repositories can wait for an approval.
pub const MOST_OPEN: usize = 10;

/// A pull request that a Git host told about, with its signature checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub repo: String,
    pub number: u64,
    pub title: String,
    /// The branch with the change, and its newest commit.
    pub branch: String,
    pub commit: String,
    /// The branch it should be merged into.
    pub into: String,
    /// Whether the change comes from another repository, or it is not certain that it does not.
    pub from_fork: bool,
    pub open: bool,
    pub author: Option<String>,
    /// The repository with the change.
    pub from_repo: Option<String>,
    /// When it was changed last, by the host's clock.
    pub changed_at: Option<i64>,
}

/// Makes, updates or closes the previews of a pull request, and says how many there are. Wake
/// `engine` afterwards. `actor` is only for the history.
pub async fn received(
    cx: &Cx,
    actor: &Actor,
    connection: &connections::Model,
    pull: &Pull,
) -> Result<usize> {
    let db = cx.db.read();
    let mut wanted = Condition::any().add(sources::Column::ConnectionId.eq(&connection.id));
    if connection.provider == "github" {
        // A public repository needs no connection to be read.
        let open = Condition::all()
            .add(sources::Column::Kind.eq(SourceKind::Github))
            .add(sources::Column::ConnectionId.is_null());
        wanted = wanted.add(open);
    }
    let mut count = 0;
    for source in sources::Entity::find().filter(wanted).all(db).await? {
        // The hosts do not care about upper and lower case in names.
        if !source.repo.as_ref().is_some_and(|repo| repo.eq_ignore_ascii_case(&pull.repo)) {
            continue;
        }
        let Ok(found) = Found::find_active(db, &source.service_id).await else { continue };
        if found.place.project.team_id != connection.team_id
            || found.place.environment.kind == EnvironmentKind::Preview
            || found.service.kind != ServiceKind::App
        {
            continue;
        }
        let service_id = found.service.id;
        let open =
            newest(cx, &service_id, pull.number).await?.filter(|row| row.closed_at.is_none());
        let done = match (open, pull.open) {
            (Some(row), false) => {
                let close = ClosePreview { id: row.id, changed_at: pull.changed_at };
                run(cx, actor, close).await.map(drop)
            }
            (None, false) => continue,
            (open, true) => {
                let follows = source.branch.is_none_or(|branch| branch == pull.into);
                if !is_on(db, &service_id).await? || (open.is_none() && !follows) {
                    continue;
                }
                let update = UpdatePreview::new(service_id, &connection.provider, pull.clone());
                run(cx, actor, update).await.map(drop)
            }
        };
        match done {
            Ok(()) => count += 1,
            // The next push tries again, and the other apps still get theirs.
            Err(Error::Conflict { message }) => {
                tracing::warn!("no preview of pull request {}: {message}", pull.number);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(count)
}

async fn newest(cx: &Cx, service_id: &str, number: u64) -> Result<Option<previews::Model>> {
    let row = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::PullRequest.eq(i64::try_from(number).unwrap_or(i64::MAX)))
        .order_by_desc(previews::Column::Id);
    Ok(row.one(cx.db.read()).await?)
}
