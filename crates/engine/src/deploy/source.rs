//! Gets the code of a service. New kinds of source are added here.

use std::path::Path;

use podnest_actions::{
    areas::services::{Found, SourceSpec},
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;
use podnest_integrations::network::Reach;

use crate::{
    Engine,
    build::{Commit, fetch, is_on, newest},
    git,
    host::{Host, registry},
};

/// Downloads the ready-made image of a service under the deploy's own name, so that it can come back
/// after the first name has moved on. Returns the port it says it listens on.
pub async fn take(
    engine: &Engine,
    found: &Found,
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
    take_image(engine, found, host, source.repo.as_deref().unwrap_or_default(), name).await
}

/// Downloads an image whose name a person typed. Every such download goes through here, because
/// Docker connects to its registry from inside the server.
pub(crate) async fn take_image(
    engine: &Engine,
    found: &Found,
    host: &dyn Host,
    image: &str,
    name: &str,
) -> Result<Option<u16>> {
    let reach = reach(engine, found).await?;
    registry::check(image, reach).await?;
    let taken = host.take_image(image, name).await;
    if reach.first_team {
        taken
    } else {
        taken.map_err(|error| registry::without_answer(error, image))
    }
}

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
    let (url, reach) = (address(engine, found, source).await?, reach(engine, found).await?);
    let mut wanted = Commit::default();
    match commit {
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

/// What Git and Docker may connect to for a service. Only the team that owns the install may use Git
/// servers and registries in the server's own network.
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
