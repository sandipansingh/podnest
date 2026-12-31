//! Gets the code of a service. New kinds of source are added here.

use std::path::Path;

use podnest_actions::areas::{
    previews,
    services::{Found, SourceSpec},
};
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;

use crate::{
    Engine,
    build::{Commit, fetch, fetch_fork, is_on, newest},
    git,
};

/// Puts the files of a commit, or of the newest one, into an empty folder. A commit that is not
/// `trusted` must be on the service's branch.
pub async fn get(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    commit: Option<&str>,
    trusted: bool,
    into: &Path,
) -> Result<Commit> {
    // Git servers only give out whole ones.
    if commit.is_some_and(|commit| !matches!(commit.len(), 40 | 64)) {
        return Err(Error::invalid("commit_sha", "Please give the full ID of the commit."));
    }
    let url = address(engine, found, source).await?;
    let mut wanted = Commit::default();
    match commit {
        Some(commit) => {
            // It would run with the app's secrets.
            if !trusted && !is_on(&url, source.branch.as_deref(), commit).await? {
                let branch = source.branch.as_deref().unwrap_or("main");
                return Err(Error::invalid(
                    "commit_sha",
                    format!("The commit {} is not on the branch \"{branch}\".", &commit[..7]),
                ));
            }
            wanted.id = commit.to_owned();
        }
        None => wanted = newest(&url, source.branch.as_deref()).await?,
    }
    let fork = previews::is_fork(engine.cx.db.read(), &found.service.id).await?;
    let got = if fork {
        fetch_fork(&url, &wanted.id, into).await?
    } else {
        fetch(&url, &wanted.id, into).await?
    };
    Ok(Commit { branch: wanted.branch, ..got })
}

/// Where Git finds the code. For a private repository it holds a token, which may last only an
/// hour, so ask again for each deploy. `build` keeps it away from logs and command lines.
pub(crate) async fn address(engine: &Engine, found: &Found, source: &SourceSpec) -> Result<Secret> {
    let repo = source.repo.as_deref().unwrap_or_default();
    match (source.kind, &source.connection_id) {
        (SourceKind::Git | SourceKind::Github, Some(id)) => {
            let host = git::host(engine, &found.place.project.team_id, id).await?;
            match host.clone_url(repo).await {
                Err(Error::NotFound { .. }) => Err(Error::invalid(
                    "source",
                    format!("The connection has no repository \"{repo}\"."),
                )),
                url => url,
            }
        }
        (SourceKind::Git, None) => Ok(repo.into()),
        (SourceKind::Github, None) => Ok(format!("https://github.com/{repo}.git").into()),
        (SourceKind::Image | SourceKind::Upload | SourceKind::Inline, _) => Err(Error::NotBuiltYet),
    }
}
