//! Gets the code of a service. New kinds of source are added here.

use std::{collections::BTreeMap, path::Path};

use podnest_actions::{
    areas::{
        connections::{find_in_team, open},
        services::{Found, SourceSpec},
    },
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;
use podnest_integrations::{
    network::Reach,
    registries::{ImageRegistry, Login, login_for},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    build::{Access, BuildRequest, Builder, Commit, Method, fetch, is_on, newest},
    git,
    host::{
        Host,
        registry::{self, Way},
    },
};

/// For the builder, while it only passes an image on.
const DOWNLOAD_MEMORY_MB: u64 = 512;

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
    host.disk().await?.check_room_for_build()?;
    let image = source.repo.as_deref().unwrap_or_default();
    let login = match &source.connection_id {
        Some(id) => Some(login(engine, found, id, image).await?),
        None => None,
    };
    take_image(engine, found, host, image, login.as_ref(), name).await
}

/// The login for a private image. Refuses an image that is not in the connection's own registry,
/// because Docker would send the login there.
async fn login(engine: &Engine, found: &Found, id: &str, image: &str) -> Result<Login> {
    let row = find_in_team(engine.cx.db.read(), &found.place.project.team_id, id).await?;
    let registry = open::<dyn ImageRegistry>(&engine.cx, &row).await?;
    login_for(&*registry, image).await
}

/// Downloads an image whose name a person typed. Every such download goes through here, because
/// Docker connects to its registry from inside the server.
pub(crate) async fn take_image(
    engine: &Engine,
    found: &Found,
    host: &dyn Host,
    image: &str,
    login: Option<&Login>,
    name: &str,
) -> Result<Option<u16>> {
    let reach = reach(engine, found).await?;
    let taken = match registry::check(image, reach).await? {
        Way::Docker => host.take_image(image, login, name).await,
        Way::Builder => take_with_builder(&engine.builder, host, image, login, name).await,
    };
    if reach.first_team {
        taken
    } else {
        taken.map_err(|error| registry::without_answer(error, image))
    }
}

/// Downloads an image without Docker: as a build that adds nothing to it. The builder reaches only
/// the internet, so it does not matter where the registry sends it. If the image has ONBUILD lines,
/// they run now, also behind the firewall. With a login, they can take nothing from elsewhere.
#[doc(hidden)]
pub async fn take_with_builder(
    builder: &Builder,
    host: &dyn Host,
    image: &str,
    login: Option<&Login>,
    name: &str,
) -> Result<Option<u16>> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-/:@[]".contains(c);
    if !image.chars().all(plain) {
        let message = format!("\"{image}\" is not a valid name. It looks like postgres:17.");
        return Err(Error::invalid("image", message));
    }
    // The builder is on Podnest's own server, and the app may run on another kind of server.
    let platform = host.platform().await?.map(|platform| format!("--platform={platform} "));
    let dockerfile = format!("FROM {}{image}\n", platform.unwrap_or_default());
    let folder = tempfile::tempdir()?;
    tokio::fs::write(folder.path().join("Dockerfile"), dockerfile).await?;
    let request = BuildRequest {
        source: folder.path().to_owned(),
        root_dir: String::new(),
        method: Method::Dockerfile { path: "Dockerfile".into() },
        args: BTreeMap::new(),
        env: BTreeMap::new(),
        login: login.map(|login| Access { login: login.clone(), image: image.to_owned() }),
        image: name.to_owned(),
        memory_mb: DOWNLOAD_MEMORY_MB,
    };
    // Nobody reads its log. Dropping this future ends it.
    let (log, _) = mpsc::channel(1);
    let built = builder.build(host, &request, log, CancellationToken::new()).await;
    let built = built.map_err(|error| match error {
        Error::Invalid { message, .. } => {
            let why = message.trim_start_matches("The build failed: ");
            Error::conflict(format!("The image {image} could not be downloaded: {why}"))
        }
        error => error,
    })?;
    Ok(built.port)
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
