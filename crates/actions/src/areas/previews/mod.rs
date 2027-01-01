//! A copy of an app or Compose project for each pull request or branch, in an environment of its
//! own.
//!
//! A pull request from the same repository gets the app's env vars and is deployed on every push,
//! like the app itself. One from another repository, a fork, may be anybody's code. Its copy gets
//! no env vars, and [`CreateDeploy`] refuses every commit that no person approved.
//!
//! [`CreateDeploy`]: crate::areas::deploys::CreateDeploy

mod actions;
mod branches;
mod data;
mod state;
#[cfg(test)]
mod tests;

use podnest_core::{Error, Result};
use podnest_db::{
    entities::{connections, deploys, previews, services, sources},
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};

use crate::{
    Actor, Cx,
    areas::{
        compose::{StackSettings, Web, page_addresses},
        connections::is_github_com,
        services::{Found, Reach},
    },
    run,
};

pub use actions::{ApprovePreview, ClosePreview, PreviewsState, SetPreviews, UpdatePreview};
pub use branches::{
    BRANCHES, BranchJob, BranchPush, look_later, open_of_branches, pushed, save_job,
};
pub(crate) use data::Swap;
pub use data::{
    Copied, DATA, DataJob, DataState, HIDEABLE, HiddenData, RetryPreviewData, SetPreviewData,
    all_copied, copied, data_done, hidden_data, newest_backup,
};
pub use state::{
    Branches, CLEAN, Details, NUMBER, OF_BRANCH, Wanted, all_details, clean_later, cleaned,
    comment_on, forget_lost, is_fork, save_comment,
};
pub(crate) use state::{all_forks, check_commit, is_of_branch, number_of, open_copies};

/// How many previews one app may have at once, those of branches too, because each needs memory. As
/// many more pull requests from other repositories can wait for an approval.
pub const MOST_OPEN: usize = 10;

/// A pull request that a Git host told about, with its signature checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub repo: String,
    /// 0 for a branch without a pull request. See [`OF_BRANCH`].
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
    if pull.number == 0 {
        return Ok(0);
    }
    let mut count = 0;
    for (found, source) in apps_of(cx, connection, Some(&pull.repo)).await? {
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
                if !Wanted::read(db, &service_id).await?.pulls || (open.is_none() && !follows) {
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

/// The apps and Compose projects whose code comes from this repository of a connection, or from any
/// of its repositories.
async fn apps_of(
    cx: &Cx,
    connection: &connections::Model,
    repo: Option<&str>,
) -> Result<Vec<(Found, sources::Model)>> {
    let db = cx.db.read();
    let mut wanted = Condition::any().add(sources::Column::ConnectionId.eq(&connection.id));
    if is_github_com(&cx.secrets, connection) {
        // A public repository needs no connection to be read.
        let open = Condition::all()
            .add(sources::Column::Kind.eq(SourceKind::Github))
            .add(sources::Column::ConnectionId.is_null());
        wanted = wanted.add(open);
    }
    let mut apps = Vec::new();
    for source in sources::Entity::find().filter(wanted).all(db).await? {
        // The hosts do not care about upper and lower case in names.
        let same = |own: &String| repo.is_none_or(|repo| own.eq_ignore_ascii_case(repo));
        if !source.repo.as_ref().is_some_and(same) {
            continue;
        }
        let Ok(found) = Found::find_active(db, &source.service_id).await else { continue };
        if found.place.project.team_id == connection.team_id
            && found.place.environment.kind != EnvironmentKind::Preview
            && matches!(found.service.kind, ServiceKind::App | ServiceKind::Compose)
        {
            apps.push((found, source));
        }
    }
    Ok(apps)
}

/// A page of a preview that visitors can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// The service in the Compose file. Empty for an app.
    pub name: String,
    pub address: String,
}

/// The pages of a preview's copy. `version` is the one that runs, or the newest one.
pub fn pages(
    copy: &services::Model,
    version: Option<&deploys::Model>,
    apps_domain: &str,
) -> Result<Vec<Page>> {
    if Reach::of(copy) != Reach::Public {
        return Ok(Vec::new());
    }
    if copy.kind != ServiceKind::Compose {
        let address = format!("{}.{apps_domain}", copy.slug);
        return Ok(vec![Page { name: String::new(), address }]);
    }
    // Only a version knows them, if nobody chose them.
    let settings = version.map_or(&copy.settings, |version| &version.settings);
    let web = StackSettings::read(&settings.0)?.web;
    let addresses = page_addresses(&copy.slug, apps_domain, &web);
    let page =
        |(web, address): (Web, Option<String>)| Some(Page { name: web.service, address: address? });
    Ok(web.into_iter().zip(addresses).filter_map(page).collect())
}

async fn newest(cx: &Cx, service_id: &str, number: u64) -> Result<Option<previews::Model>> {
    let row = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::PullRequest.eq(i64::try_from(number).unwrap_or(i64::MAX)))
        .order_by_desc(previews::Column::Id);
    Ok(row.one(cx.db.read()).await?)
}
