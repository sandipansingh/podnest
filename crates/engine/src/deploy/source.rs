//! Gets the code of a service. New kinds of source are added here.

use std::path::Path;

use podnest_actions::{
    areas::{
        git::fits,
        services::{Found, SourceSpec},
    },
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;
use podnest_integrations::network::Reach;

use crate::{
    Engine,
    build::{Commit, commits, fetch, is_on, newest, tags},
    git,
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
/// `trusted` must be on the service's branch, or have a tag that it follows.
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
    let (url, reach) = (address(engine, found, source).await?, reach(engine, found).await?);
    let mut wanted = Commit::default();
    match commit {
        Some(commit) => {
            // It would run with the app's secrets.
            let place = if trusted { None } else { followed(&url, source, commit, reach).await? };
            if !trusted && place.is_none() {
                let place = match &source.tag_pattern {
                    Some(pattern) => format!("has no tag that fits \"{pattern}\""),
                    None => {
                        let branch = source.branch.as_deref().unwrap_or("main");
                        format!("is not on the branch \"{branch}\"")
                    }
                };
                let message = format!("The commit {} {place}.", &commit[..7]);
                return Err(Error::invalid("commit_sha", message));
            }
            wanted.id = commit.to_owned();
            wanted.branch = place.unwrap_or_default();
        }
        None => match &source.tag_pattern {
            Some(pattern) => {
                let mut fitting = fitting_tags(&url, source, pattern, reach).await?.into_iter();
                wanted = fitting.next().ok_or_else(|| no_tag(source, pattern))?;
            }
            None => wanted = newest(&url, source.branch.as_deref(), reach).await?,
        },
    }
    let got = fetch(&url, &wanted.id, into, reach).await?;
    Ok(Commit { branch: wanted.branch, ..got })
}

/// The branch or tag through which the service follows a commit. `None` means that it does not. The
/// name is empty for the repository's main branch.
pub(crate) async fn followed(
    url: &Secret,
    source: &SourceSpec,
    commit: &str,
    reach: Reach,
) -> Result<Option<String>> {
    if let Some(pattern) = &source.tag_pattern {
        let fitting = fitting_tags(url, source, pattern, reach).await?;
        return Ok(fitting.into_iter().find(|tag| tag.id == commit).map(|tag| tag.branch));
    }
    let branch = source.branch.as_deref();
    let on_it = is_on(url, branch, commit, reach).await?;
    Ok(on_it.then(|| branch.unwrap_or_default().to_owned()))
}

/// The commits of the tags that a service follows, the highest version first. If the service also
/// names a branch, only tags on that branch count.
pub(crate) async fn fitting_tags(
    url: &Secret,
    source: &SourceSpec,
    pattern: &str,
    reach: Reach,
) -> Result<Vec<Commit>> {
    let mut all = tags(url, reach).await?;
    all.retain(|tag| fits(pattern, &tag.branch));
    if let (Some(branch), false) = (&source.branch, all.is_empty()) {
        let on_branch = commits(url, Some(branch), reach).await?;
        all.retain(|tag| on_branch.contains(&tag.id));
    }
    Ok(all)
}

pub(crate) fn no_tag(source: &SourceSpec, pattern: &str) -> Error {
    let place = source.branch.as_ref().map(|branch| format!(" on the branch \"{branch}\""));
    let message =
        format!("The repository has no tag{} that fits \"{pattern}\".", place.unwrap_or_default());
    Error::invalid("tag_pattern", message)
}

/// What Git may connect to for a service. Only the team that owns the install may use Git servers in
/// the server's own network.
pub(crate) async fn reach(engine: &Engine, found: &Found) -> Result<Reach> {
    let owner = instance_team(engine.cx.db.read()).await?;
    Ok(Reach::new(owner == found.place.project.team_id))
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
