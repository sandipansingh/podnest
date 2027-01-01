//! Gets the code of a service. New kinds of source are added here.

use std::{collections::BTreeMap, path::Path};

use podnest_actions::{
    areas::{
        connections::{find_in_team, open},
        deploy_keys,
        git::fits,
        previews::is_fork,
        repo_ids,
        services::{BaseImage, Found, PrivateSubmodule, SourceSpec},
    },
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;
use podnest_integrations::{
    git::GitHost,
    network::Reach,
    registries::{ImageRegistry, Login, fit, login_for, registry_of},
};
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    build::{
        Access, BuildRequest, Builder, Commit, LIMIT, Method, Repository, SshKey, commits,
        fetch_with, host_key, is_on, newest, tags,
    },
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

/// The login for an image, if one of these connections is for its registry.
pub(crate) async fn login_among(
    engine: &Engine,
    found: &Found,
    connections: &[String],
    image: &str,
) -> Result<Option<Login>> {
    // A stranger's file could name any private image.
    if connections.is_empty() || is_fork(engine.cx.db.read(), &found.service.id).await? {
        return Ok(None);
    }
    let mut fits = Vec::new();
    for id in connections {
        let row = find_in_team(engine.cx.db.read(), &found.place.project.team_id, id).await?;
        let registry = open::<dyn ImageRegistry>(&engine.cx, &row).await?;
        if let Some(length) = fit(&*registry, image) {
            fits.push((length, registry));
        }
    }
    let Some(best) = fits.iter().map(|(length, _)| *length).max() else { return Ok(None) };
    let mut best = fits.into_iter().filter(|(length, _)| *length == best);
    match (best.next(), best.next()) {
        (Some((_, registry)), None) => login_for(&*registry, image).await.map(Some),
        _ => {
            let message = format!(
                "Two connections are for {}. Leave only one of them in the settings, or say in the \
                 connections which images each is for.",
                registry_of(image)
            );
            Err(Error::invalid("registries", message))
        }
    }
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
    let taken = take_from(engine, reach, host, image, login, name).await;
    let choose = "choose it in the settings of this service";
    let taken = taken.map_err(|error| registry::advise(error, image, choose));
    if reach.first_team {
        taken
    } else {
        taken.map_err(|error| registry::without_answer(error, image))
    }
}

/// An image that the owner of the install chose, for everybody. Others see the errors too, so what
/// the registry answered is left out of them.
pub(crate) async fn take_owners_image(
    engine: &Engine,
    host: &dyn Host,
    image: &str,
    name: &str,
) -> Result<Option<u16>> {
    let taken = take_from(engine, Reach::new(true), host, image, None, name).await;
    taken.map_err(|error| registry::without_answer(error, image))
}

async fn take_from(
    engine: &Engine,
    reach: Reach,
    host: &dyn Host,
    image: &str,
    login: Option<&Login>,
    name: &str,
) -> Result<Option<u16>> {
    match registry::check(image, reach).await? {
        Way::Docker => host.take_image(image, login, name).await,
        Way::Builder => {
            // Dropping the download ends it.
            let taken = take_with_builder(&engine.builder, host, image, login, name);
            timeout(registry::LONGEST_DOWNLOAD, taken).await.unwrap_or_else(|_| {
                let message =
                    format!("The image \"{image}\" could not be downloaded within 30 minutes.");
                Err(Error::invalid("image", message))
            })
        }
    }
}

/// The private images that a Dockerfile may use, with the login for each.
pub async fn bases(engine: &Engine, found: &Found, images: &[BaseImage]) -> Result<Vec<Access>> {
    let mut bases = vec![];
    for BaseImage { image, connection_id } in images {
        let login = login(engine, found, connection_id, image).await?;
        bases.push(Access { login, image: image.clone() });
    }
    Ok(bases)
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
    let platform = host.platform().await?;
    let flag = platform.as_ref().map(|platform| format!("--platform={platform} "));
    let dockerfile = format!("FROM {}{image}\n", flag.unwrap_or_default());
    let folder = tempfile::tempdir()?;
    tokio::fs::write(folder.path().join("Dockerfile"), dockerfile).await?;
    let request = BuildRequest {
        source: folder.path().to_owned(),
        root_dir: String::new(),
        method: Method::Dockerfile { path: "Dockerfile".into(), stage: None },
        args: BTreeMap::new(),
        env: BTreeMap::new(),
        open: None,
        facts: BTreeMap::new(),
        no_cache: false,
        login: login.map(|login| Access { login: login.clone(), image: image.to_owned() }),
        bases: vec![],
        image: name.to_owned(),
        memory_mb: DOWNLOAD_MEMORY_MB,
    };
    // Nobody reads its log. Dropping this future ends it.
    let (log, _) = mpsc::channel(1);
    let built = builder.build(host, &request, log, CancellationToken::new()).await;
    let built = built.map_err(|error| match error {
        // It is about this image, because the build has no other.
        Error::Invalid { field, .. } if field == LIMIT => registry::limited(image, login.is_some()),
        Error::Invalid { message, .. } if registry::is_for_others(&message) => {
            registry::for_others(image, platform.as_deref())
        }
        Error::Invalid { message, .. } => {
            let why = message.trim_start_matches("The build failed: ");
            Error::conflict(format!("The image {image} could not be downloaded: {why}"))
        }
        error => error,
    })?;
    Ok(built.port)
}

/// The addresses of the private repositories that a person named for submodules, each with its own
/// sign-in. They come from the host and never from the code.
pub async fn submodules(
    engine: &Engine,
    found: &Found,
    named: &[PrivateSubmodule],
) -> Result<Vec<Secret>> {
    let mut addresses = vec![];
    for PrivateSubmodule { repo, connection_id } in named {
        let host = git::host(engine, &found.place.project.team_id, connection_id).await?;
        same_repo(engine, found, &*host, connection_id, repo).await?;
        addresses.push(host.clone_url(repo).await.map_err(|error| match error {
            Error::NotFound { .. } => Error::invalid(
                "submodules",
                format!("The connection for private submodules has no repository \"{repo}\"."),
            ),
            error => error,
        })?);
    }
    Ok(addresses)
}

/// How the code is fetched.
#[derive(Default)]
pub struct Fetching<'a> {
    /// This commit was deployed before, so nobody has to check that it is on the branch.
    pub trusted: bool,
    /// The submodules that a person allowed, with their sign-in.
    pub private: &'a [Secret],
    /// Leaves the folder `.git`.
    pub keep_git: bool,
}

/// Puts the files of a commit, or of the newest one, into an empty folder. A commit that is not
/// `trusted` must be on the service's branch, or have a tag that it follows. `private` are the
/// addresses of `submodules`.
pub async fn get(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    commit: Option<&str>,
    way: Fetching<'_>,
    into: &Path,
) -> Result<Commit> {
    let Fetching { trusted, private, keep_git } = way;
    // Git servers only give out whole ones.
    if commit.is_some_and(|commit| !matches!(commit.len(), 40 | 64)) {
        return Err(Error::invalid("commit_sha", "Please give the full ID of the commit."));
    }
    is_known(engine, found, source).await?;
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
    let got = fetch_with(&url, &wanted.id, into, reach, private, keep_git).await?;
    Ok(Commit { branch: wanted.branch, ..got })
}

/// The branch or tag through which the service follows a commit. `None` means that it does not. The
/// name is empty for the repository's main branch.
pub(crate) async fn followed(
    url: &Repository,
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
    url: &Repository,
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

/// What Git and Docker may connect to for a service. Only the team that owns the install may use Git
/// servers and registries in the server's own network.
pub(crate) async fn reach(engine: &Engine, found: &Found) -> Result<Reach> {
    let owner = instance_team(engine.cx.db.read()).await?;
    Ok(Reach::new(owner == found.place.project.team_id))
}

/// Where Git finds the code. For a private repository it holds a token, which may last only an
/// hour, so ask again for each deploy. `build` keeps it away from logs and command lines.
pub(crate) async fn address(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
) -> Result<Repository> {
    let repo = source.repo.as_deref().unwrap_or_default();
    match (source.kind, &source.connection_id) {
        (SourceKind::Git | SourceKind::Github, Some(id)) => {
            let host = git::host(engine, &found.place.project.team_id, id).await?;
            match host.clone_url(repo).await {
                Err(Error::NotFound { .. }) => Err(Error::invalid(
                    "source",
                    format!("The connection has no repository \"{repo}\"."),
                )),
                url => url.map(Into::into),
            }
        }
        (SourceKind::Git, None) => {
            let key = deploy_key(engine, found, source).await?;
            Ok(Repository { url: repo.into(), key })
        }
        (SourceKind::Github, None) => {
            Ok(Secret::from(format!("https://github.com/{repo}.git")).into())
        }
        (SourceKind::Image | SourceKind::Upload | SourceKind::Inline, _) => Err(Error::NotBuiltYet),
    }
}

/// Call it before code is taken, because a name at a Git host can go to somebody else. Looking for new
/// commits does without, or every look would cost the host's limit more questions.
pub(crate) async fn is_known(engine: &Engine, found: &Found, source: &SourceSpec) -> Result<()> {
    let (SourceKind::Git | SourceKind::Github, Some(id), Some(repo)) =
        (source.kind, &source.connection_id, &source.repo)
    else {
        return Ok(());
    };
    let host = git::host(engine, &found.place.project.team_id, id).await?;
    same_repo(engine, found, &*host, id, repo).await
}

/// Refuses a repository that only has the name of the one that the code came from so far.
async fn same_repo(
    engine: &Engine,
    found: &Found,
    host: &dyn GitHost,
    connection_id: &str,
    repo: &str,
) -> Result<()> {
    let service_id = &found.service.id;
    let known = repo_ids::of(engine.cx.db.read(), service_id, connection_id, repo).await?;
    let id = match (host.repo_id(repo).await, &known) {
        (Ok(Some(id)), _) => id,
        (Ok(None), _) => return Ok(()),
        (Err(error), Some(_)) => return Err(error),
        // Some tokens may read the code and nothing else. Reading the code says what is wrong.
        (Err(error), None) => {
            tracing::warn!("the ID of the repository {repo} is not known: {error}");
            return Ok(());
        }
    };
    let known = match known {
        Some(known) => known,
        None => repo_ids::remember(&engine.cx, service_id, connection_id, repo, &id).await?,
    };
    if known == id {
        return Ok(());
    }
    let message = format!(
        "{repo} is another repository than before. The old one was renamed or deleted, and this one \
         has its name now. If you want to deploy this one, choose any other repository in the \
         settings, save, and choose {repo} again."
    );
    Err(Error::invalid("source", message))
}

/// The key that a person made for this address. At the first use, it also remembers the key of the
/// Git server. Without a key, `build` says what to do.
async fn deploy_key(engine: &Engine, found: &Found, source: &SourceSpec) -> Result<Option<SshKey>> {
    let id = &found.service.id;
    if !source.is_over_ssh() {
        return Ok(None);
    }
    let Some(key) = deploy_keys::of(engine.cx.db.read(), id).await? else { return Ok(None) };
    if !key.is_for(source) {
        let message = format!(
            "The deploy key is for {}, and the app has another address now. Remove the key in the \
             settings, make a new one and add it at the Git host.",
            key.repo
        );
        return Err(Error::invalid("source", message));
    }
    let private = key.private(&engine.cx, id)?;
    let host_key = match key.host_key {
        Some(known) => known,
        None => {
            let shown = host_key(&key.repo.into(), reach(engine, found).await?).await?;
            deploy_keys::remember_host(&engine.cx, id, &key.public_key, &shown).await?
        }
    };
    Ok(Some(SshKey { private, host_key }))
}
