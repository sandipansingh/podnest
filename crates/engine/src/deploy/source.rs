//! Gets the code of a service. New kinds of source are added here.

use std::path::Path;

use podnest_actions::areas::services::SourceSpec;
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;
use podnest_integrations::network::Reach;

use crate::{
    build::{Commit, fetch, is_on, newest},
    host::Host,
};

/// Downloads the ready-made image of a service under the deploy's own name, so that it can come back
/// after the first name has moved on. Returns the port it says it listens on.
pub async fn take(
    host: &dyn Host,
    source: &SourceSpec,
    commit: Option<&str>,
    name: &str,
) -> Result<Option<u16>> {
    if commit.is_some() {
        return Err(Error::invalid("commit_sha", "This service runs an image, not a commit."));
    }
    // Private images come with the connections.
    if source.connection_id.is_some() {
        return Err(Error::NotBuiltYet);
    }
    host.disk().await?.check_room_for_build()?;
    host.take_image(source.repo.as_deref().unwrap_or_default(), name).await
}

/// Puts the files of a commit, or of the newest one, into an empty folder. A commit that is not
/// `trusted` must be on the service's branch. `reach` is what the service's team may connect to.
pub async fn get(
    source: &SourceSpec,
    commit: Option<&str>,
    trusted: bool,
    into: &Path,
    reach: Reach,
) -> Result<Commit> {
    let url = address(source)?;
    let mut wanted = Commit::default();
    match commit {
        // Git servers only give out whole ones.
        Some(commit) if !matches!(commit.len(), 40 | 64) => {
            return Err(Error::invalid("commit_sha", "Please give the full ID of the commit."));
        }
        Some(commit) => {
            // It would run with the app's secrets.
            if !trusted && !is_on(&url, source.branch.as_deref(), commit, reach).await? {
                let branch = source.branch.as_deref().unwrap_or("main");
                return Err(Error::invalid(
                    "commit_sha",
                    format!("The commit {} is not on the branch \"{branch}\".", &commit[..7]),
                ));
            }
            wanted.id = commit.to_owned();
        }
        None => wanted = newest(&url, source.branch.as_deref(), reach).await?,
    }
    let got = fetch(&url, &wanted.id, into, reach).await?;
    Ok(Commit { branch: wanted.branch, ..got })
}

fn address(source: &SourceSpec) -> Result<Secret> {
    let repo = source.repo.as_deref().unwrap_or_default();
    match source.kind {
        // Private repositories come with the connections.
        _ if source.connection_id.is_some() => Err(Error::NotBuiltYet),
        SourceKind::Git => Ok(repo.into()),
        SourceKind::Github => Ok(format!("https://github.com/{repo}.git").into()),
        SourceKind::Image | SourceKind::Upload | SourceKind::Inline => Err(Error::NotBuiltYet),
    }
}
