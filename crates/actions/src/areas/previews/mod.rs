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
mod files;
mod pulls;
mod refused;
mod request;
mod state;
#[cfg(test)]
mod tests;
mod vars;

use podnest_core::Result;
use podnest_db::{
    entities::{connections, deploys, services, sources},
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};

use crate::{
    Cx,
    areas::{
        compose::{StackSettings, Web, page_addresses},
        connections::is_github_com,
        services::{Found, Reach},
    },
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
pub use pulls::{PULL, PullJob, SKIP_PREVIEW, received};
pub use refused::{Refused, note_branch, refused};
pub use request::RequestPreview;
pub use state::{
    Branches, CLEAN, Details, NUMBER, OF_BRANCH, Wanted, all_details, clean_later, cleaned,
    comment_on, forget_lost, is_fork, save_comment,
};
pub(crate) use state::{all_forks, check_commit, is_of_branch, number_of, open_copies};
pub use vars::{PreviewVar, SetPreviewVars, VarValue, WantedVar, fill_vars, preview_vars};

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
    /// The names of all its labels. `None` if the host does not tell them.
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    /// Whether the message is only about its labels, so that there is nothing new to build.
    #[serde(default)]
    pub relabeled: bool,
    /// The main branch of the repository, if the host told it.
    #[serde(default)]
    pub main: Option<String>,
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
