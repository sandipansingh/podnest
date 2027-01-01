//! Everything a version needs before the running one is touched: its file, its images.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    compose::{
        BuildSecret, Content, Dockerfile, From, MOST_BYTES, StackSettings, above, check_file,
        merge, missing_warning, project_path,
    },
    deploys::{DeployEnv, RUNNING, is_without_cache},
    previews::is_fork,
    services::{BuildPlace, Found, SourceSpec},
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::deploys,
    kinds::{DeployState, ServiceKind, SourceKind},
    sea_orm::{ActiveValue::Set, IntoActiveModel},
    values::Json,
};
use tokio_util::sync::CancellationToken;

use super::{
    count, learn,
    missing::{self, missing},
    remove_images, save,
    version::Version,
};
use crate::{
    Engine,
    build::{BuildRequest, Method, file, folder},
    build_servers::{self, Place, Turn},
    deploy::{advance, build_memory_mb, facts, find, log, ran_before, source, until, values},
    engine::BUILDS,
};

/// The names Docker Compose looks for, in its order.
const USUAL_NAMES: [&str; 4] =
    ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];
/// They are saved with every version.
const MOST_FILES: usize = 1000;
/// For one project.
const MOST_COMPOSE_FILES: usize = 10;
const MOST_FILE_BYTES: usize = 4 * 1024 * 1024;

/// A build takes no longer secret. `build::check_env` says so too, after the file was read.
const MOST_SECRET_BYTES: u64 = 100 * 1024;

/// Gets the files and images of a version, and saves with it what is needed to run it again. `None`
/// means that another job goes on, when a build server has a place.
pub(super) async fn prepare(
    engine: &Engine,
    found: &Found,
    row: deploys::Model,
    env: &DeployEnv,
    turn: Turn<'_>,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<Option<deploys::Model>> {
    let service_id = &found.service.id;
    let disk = engine.host(&found.service.server_id).await?.disk().await?;
    disk.check_room_for_build()?;
    let builds = engine.config.data_dir.join(BUILDS);
    tokio::fs::create_dir_all(&builds).await?;
    let code = tempfile::tempdir_in(&builds)?;
    let mut settings = StackSettings::read(&row.settings.0)?;
    settings.fills_env_files = true;
    settings.opens_all_ports = true;
    settings.reads_profiles = true;
    let from = SourceSpec::find(engine.cx.db.read(), service_id).await?;
    let from = from.filter(|from| from.kind != SourceKind::Inline);

    let mut change = row.clone().into_active_model();
    // With the commit, once it is known.
    let mut told = row.clone();
    let base;
    let mut content;
    if let Some(from) = &from {
        log.say("Getting the source code").await;
        let known = ran_before(engine, &row).await?;
        let way = source::Fetching { trusted: known, ..Default::default() };
        let get = source::get(engine, found, from, row.commit_sha.as_deref(), way, code.path());
        let commit = until(stop, get).await?;
        for note in &commit.notes {
            log.say(note).await;
        }
        if row.commit_message.is_none() {
            change.commit_message = Set(Some(commit.message));
        }
        if !commit.branch.is_empty() {
            told.branch = Some(commit.branch.clone());
            change.branch = Set(Some(commit.branch));
        }
        told.commit_sha = Some(commit.id.clone());
        change.commit_sha = Set(Some(commit.id));
        let root = folder(code.path(), &from.root_dir)?;
        let (paths, text) = compose_files(&root, settings.path.as_deref())?;
        let path = paths.first().cloned().unwrap_or_default();
        base = Base { root, folder: path.rsplit_once('/').map_or("", |(at, _)| at).to_owned() };
        let files = settings.own_files(&engine.cx, service_id)?;
        check_names(&paths, &base.folder, &files)?;
        content = Content { compose: text.into(), files, ..Default::default() };
        base.collect(".env", &mut content.raw)?;
    } else {
        base = Base { root: code.path().to_owned(), folder: String::new() };
        content = settings.open(&engine.cx, service_id)?;
    }

    settings.facts = facts_of(engine, found, &told, env, &settings).await?;
    let version = Version::read(&row.id, settings.clone(), &content, values(env))?;
    let get = |name: &str| version.env.get(name).map(|value| value.expose().to_owned());
    let web = &settings.web;
    let (text, folders) = (content.compose.expose(), &settings.server_folders);
    let checked = check_file(text, web, folders, settings.open_ports, base.levels(), &get)?;
    for warning in checked.warnings.into_iter().chain(missing_warning(&checked.missing)) {
        log.say(&warning).await;
    }
    // A one-click service and a Swarm have no such switch.
    let has_switch = found.service.kind == ServiceKind::Compose && !settings.swarm;
    if has_switch
        && !settings.open_ports
        && let Some(closed) = closed_ports(&version.project.server_ports())
    {
        log.say(&closed).await;
    }
    learn::from_live(engine, found, &version.project, &mut settings).await;
    if !settings.swarm {
        // What is known as a task must not run next to itself.
        let (copies, notes) = version.project.copies(settings.open_ports, &settings.run_once);
        settings.copies = copies;
        for note in notes {
            log.say(&note).await;
        }
    }
    settings.count(Some(&version.project));
    count(engine, service_id, &settings).await?;
    if from.is_some() {
        // Over those from Git, so a Dockerfile sees them too.
        for path in content.files.keys() {
            base.write(path, version.files.get(path).map_or(&[], |bytes| bytes))?;
        }
        for service in version.project.services.values() {
            for file in &service.env_files {
                base.collect(&file.path, &mut content.raw)?;
            }
            for mount in &service.mounts {
                if let From::Project(path) = &mount.from
                    && !version.project.files.contains_key(path)
                {
                    base.collect(path, &mut content.raw)?;
                }
            }
        }
        settings.seal(&engine.cx, service_id, &content)?;
    } else {
        write_files(&base.root, &version.files)?;
    }
    // A password may change with it, so a person should hear of it once.
    if let Some(live) = &found.service.live_deploy_id
        && !StackSettings::read(&find(engine, live).await?.settings.0)?.fills_env_files
    {
        let all = Version::read(&row.id, settings.clone(), &content, values(env))?.newly_filled();
        if !all.is_empty() {
            let names = all.into_iter().collect::<Vec<_>>().join(", ");
            log.say(&format!(
                "Values in env files are now read like in Docker Compose, where $NAME and ${{NAME}} \
                 stand for another value. This changes {names}. To keep a $, write $$ or put the \
                 value in single quotes."
            ))
            .await;
        }
    }
    let is_there = |path: &str| {
        let on_disk = base.at(path).map(|path| base.root.join(path));
        version.project.files.contains_key(path)
            || on_disk.is_ok_and(|path| path.symlink_metadata().is_ok())
    };
    for line in missing::lines(&missing(&version.project, is_there), from.is_some()) {
        log.say(&line).await;
    }

    settings.images = version
        .project
        .services
        .keys()
        .map(|name| {
            let maker = version.project.built_by(name).unwrap_or(name);
            (name.clone(), own_image(service_id, &row.id, maker))
        })
        .collect();
    change.settings = Set(Json(settings.to_json()));
    // `up` works on a version that no job knows.
    if RUNNING.contains(&row.state) {
        advance(engine, &row.id, DeployState::Building, change).await?;
    } else {
        save(engine, change).await?;
    }
    let row = find(engine, &row.id).await?;
    let mut version = Version { settings, ..version };
    let mut place = Place::Here;
    if version.project.services.values().any(|service| service.build.is_some()) {
        let host = engine.host(&found.service.server_id).await?;
        let elsewhere = version.settings.build_on == BuildPlace::BuildServer;
        match build_servers::place(engine, found, &row, elsewhere, &*host, turn, log).await? {
            Some(found) => place = found,
            None => return Ok(None),
        }
    }
    match images(engine, found, (&version, env), &base, &place, log, stop).await {
        Ok(ids) => version.settings.image_ids = ids,
        Err(error) => {
            remove_images(engine, found, &row).await;
            return Err(error);
        }
    }
    let mut change = row.into_active_model();
    let id = version.id;
    change.settings = Set(Json(version.settings.to_json()));
    save(engine, change).await?;
    find(engine, &id).await.map(Some)
}

/// The name of the image of one service in one version. Nothing else uses it, so a later download
/// cannot change it, and it is removed with its version.
pub(crate) fn own_image(service_id: &str, deploy_id: &str, name: &str) -> String {
    format!("podnest-app/{service_id}:{deploy_id}-{name}")
}

/// Builds and downloads. Returns the IDs of those that were downloaded.
async fn images(
    engine: &Engine,
    found: &Found,
    (version, env): (&Version, &DeployEnv),
    base: &Base,
    place: &Place,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<BTreeMap<String, String>> {
    let host = engine.host(&found.service.server_id).await?;
    // Those of the version that the project may still use.
    let now = StackSettings::read(&found.service.settings.0)?.base_images;
    let mut bases = version.settings.base_images.clone();
    bases.retain(|base| now.contains(base));
    // A stranger's Dockerfile could take the private images with it.
    if !bases.is_empty() && is_fork(engine.cx.db.read(), &found.service.id).await? {
        log.say("The code of a fork gets no private base images").await;
        bases.clear();
    }
    let row = find(engine, &version.id).await?;
    let no_cache = is_without_cache(engine.cx.db.read(), &row).await?;
    // Those of a `.env` file in the project are for the build too.
    let mut for_build = version.env.clone();
    for_build.retain(|name, _| !version.facts.contains_key(name));
    for_build.retain(|name, _| env.get(name).is_none_or(|value| value.build_time));
    let mut ids = BTreeMap::new();
    log.is_about(version.project.services.keys().cloned());
    for (name, service) in &version.project.services {
        let own = own_image(&found.service.id, &version.id, name);
        if let Some(maker) = version.project.built_by(name) {
            log.say(&format!("{name} uses the image that {maker} builds")).await;
            continue;
        }
        let Some(build) = &service.build else {
            let image = service.image.as_deref().unwrap_or_default();
            log.say(&format!("Downloading {image}")).await;
            let registries = &version.registries;
            let login = until(stop, source::login_among(engine, found, registries, image)).await?;
            let login = login.as_ref();
            until(stop, source::take_image(engine, found, &*host, image, login, &own)).await?;
            ids.extend(host.image_id(&own).await?.map(|id| (name.clone(), id)));
            continue;
        };
        log.say_of("Building", name).await;
        let mut env = for_build.clone();
        for (id, secret) in &build.secrets {
            let value = match secret {
                BuildSecret::Text(text) => text.clone(),
                BuildSecret::Path(path) => secret_of(&base.root, &base.at(path)?)?,
            };
            env.insert(id.clone(), value);
        }
        let stage = build.target.clone();
        let method = match &build.dockerfile {
            Dockerfile::Context(path) => Method::Dockerfile { path: path.clone(), stage },
            Dockerfile::Text(text) => Method::Written { text: text.clone(), ignore: None, stage },
            Dockerfile::Project(path) => {
                let path = base.at(path)?;
                let text = text_of(&base.root, &path)?;
                let ignore = format!("{path}.dockerignore");
                let ignore = base.root.join(&ignore).exists().then_some(ignore);
                let ignore = ignore.map(|path| text_of(&base.root, &path)).transpose()?;
                Method::Written { text, ignore, stage }
            }
        };
        let request = BuildRequest {
            source: base.root.clone(),
            root_dir: base.at(&build.context)?,
            method,
            args: build.args.clone(),
            env,
            open: None,
            facts: version.facts.clone(),
            no_cache,
            login: None,
            // A login can end after an hour, so each build gets a new one.
            bases: until(stop, source::bases(engine, found, &bases)).await?,
            image: own,
            memory_mb: build_memory_mb(),
        };
        let built = place.build(engine, &*host, request, log, stop).await;
        built.map_err(|error| match error {
            Error::Invalid { field, message } => {
                Error::Invalid { field, message: format!("{name}: {message}") }
            }
            error => error,
        })?;
    }
    Ok(ids)
}

/// What Podnest tells about a version: its address, commit and branch, if they are known.
async fn facts_of(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    env: &DeployEnv,
    settings: &StackSettings,
) -> Result<BTreeMap<String, String>> {
    let mut all = facts::of(engine, found, row, env).await?;
    // The first page is the one that the address of the project leads to.
    if let Some(host) = settings.web.first().and_then(|web| web.host.as_ref())
        && let Some(url) = all.get_mut(facts::URL)
    {
        *url = format!("https://{host}");
    }
    Ok(all)
}

/// A file whose text a build gets as a secret.
fn secret_of(base: &Path, path: &str) -> Result<Secret> {
    let found = file(base, path)?;
    let text = (found.metadata()?.len() <= MOST_SECRET_BYTES)
        .then(|| std::fs::read_to_string(found).ok())
        .flatten();
    text.map(Secret::from).ok_or_else(|| {
        let message = format!("{path} cannot be a secret of a build. It may be 100 KB of text.");
        Error::invalid("source", message)
    })
}

/// Fails if an own file would seem to take the place of one of the Compose files.
fn check_names(compose: &[String], folder: &str, own: &BTreeMap<String, Secret>) -> Result<()> {
    let is_own = |path: &&String| {
        let inside = Path::new(path).strip_prefix(folder).ok().and_then(Path::to_str);
        inside.is_some_and(|path| own.contains_key(path))
    };
    let Some(path) = compose.iter().find(is_own) else { return Ok(()) };
    Err(Error::conflict(format!(
        "One of the project's own files has the name of the Compose file {path}, which comes from \
         Git. Give it another name, or paste the Compose file in instead."
    )))
}

/// Several files have a colon between them, like in `COMPOSE_FILE` of Docker Compose. Paths in all
/// of them start at the folder of the first one. Their paths are given back too.
fn compose_files(root: &Path, path: Option<&str>) -> Result<(Vec<String>, String)> {
    let all = path.filter(|path| path.contains(':') && !root.join(path).exists());
    let Some(all) = all else {
        let (path, text) = compose_file(root, path)?;
        return Ok((vec![path], text));
    };
    let paths: Vec<_> = all.split(':').map(str::trim).filter(|path| !path.is_empty()).collect();
    if paths.len() > MOST_COMPOSE_FILES {
        let message = format!("More than {MOST_COMPOSE_FILES} Compose files are too many.");
        return Err(Error::invalid("path", message));
    }
    let files: Vec<_> =
        paths.into_iter().map(|path| compose_file(root, Some(path))).collect::<Result<_>>()?;
    let text = merge(&files)?;
    Ok((files.into_iter().map(|(path, _)| path).collect(), text))
}

fn compose_file(root: &Path, path: Option<&str>) -> Result<(String, String)> {
    let path = match path {
        Some(path) => path.trim_start_matches("./"),
        None => USUAL_NAMES.into_iter().find(|name| root.join(name).exists()).ok_or_else(|| {
            let message = "The repository has no compose.yaml. If it has another name or is in a \
                           folder, set its path.";
            Error::invalid("path", message)
        })?,
    };
    let found = file(root, path)?;
    if found.metadata()?.len() > MOST_BYTES as u64 {
        return Err(Error::invalid("compose", "The file is larger than 1 MB."));
    }
    let text = std::fs::read_to_string(found)
        .map_err(|_| Error::invalid("compose", format!("{path} is not a text file.")))?;
    Ok((project_path(path).unwrap_or_default(), text))
}

fn text_of(root: &Path, path: &str) -> Result<String> {
    let found = file(root, path)?;
    let text = (found.metadata()?.len() <= MOST_BYTES as u64)
        .then(|| std::fs::read_to_string(found).ok())
        .flatten();
    text.ok_or_else(|| Error::invalid("source", format!("\"{path}\" could not be read.")))
}

/// Where the files of a project are while it is prepared.
struct Base {
    /// What no path may leave.
    root: PathBuf,
    /// The folder of the Compose file in it.
    folder: String,
}

impl Base {
    /// How many folders are above the Compose file.
    fn levels(&self) -> usize {
        self.folder.split('/').filter(|part| !part.is_empty()).count()
    }

    /// Where a path of the project is in `root`.
    fn at(&self, path: &str) -> Result<String> {
        let (up, rest) = above(path).unwrap_or((0, path));
        let mut parts: Vec<_> = self.folder.split('/').filter(|part| !part.is_empty()).collect();
        let left = parts.len().checked_sub(up).ok_or_else(|| {
            Error::invalid("source", "A path in the Compose file is outside the project.")
        })?;
        parts.truncate(left);
        parts.extend(Some(rest).filter(|rest| !rest.is_empty()));
        Ok(parts.join("/"))
    }

    /// Puts a file into the code, which may be from a stranger. So it follows no link, because that
    /// could lead to any place on this server.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let taken = |at: &str| {
            Error::conflict(format!(
                "The project's own file \"{path}\" cannot be used, because \"{at}\" is something \
                 else in the repository."
            ))
        };
        let at = self.at(path)?;
        let mut to = self.root.clone();
        let mut parts = at.split('/').peekable();
        while let Some(part) = parts.next() {
            to.push(part);
            let there = to.symlink_metadata().ok();
            match (there, parts.peek()) {
                (Some(there), Some(_)) if !there.is_dir() => return Err(taken(part)),
                (Some(there), None) if there.is_dir() => return Err(taken(part)),
                (Some(_), None) => std::fs::remove_file(&to)?,
                (None, Some(_)) => std::fs::create_dir(&to)?,
                _ => {}
            }
        }
        Ok(std::fs::write(to, bytes)?)
    }

    fn collect(&self, path: &str, into: &mut BTreeMap<String, Secret>) -> Result<()> {
        collect(&self.root, &self.at(path)?, path, into)
    }
}

/// Reads a file, or a folder with everything in it. One that is missing becomes an empty folder
/// later, like Docker does it. `name` is the path that the project knows it by.
fn collect(base: &Path, path: &str, name: &str, into: &mut BTreeMap<String, Secret>) -> Result<()> {
    let Ok(kind) = base.join(path).symlink_metadata() else { return Ok(()) };
    if kind.is_dir() {
        for entry in std::fs::read_dir(folder(base, path)?)? {
            let own = entry?.file_name();
            let own = own.to_str().filter(|name| !name.chars().any(char::is_control));
            let own = own.ok_or_else(|| {
                Error::invalid("source", format!("A file in \"{path}\" has an odd name."))
            })?;
            if own != ".git" {
                let below =
                    |folder: &str| format!("{folder}/{own}").trim_start_matches('/').to_owned();
                collect(base, &below(path), &below(name), into)?;
            }
        }
        return Ok(());
    }
    // Follows a link, unless it leads out of the project.
    let found = file(base, path)?;
    let used: usize = into.values().map(|text| text.expose().len() / 4 * 3).sum();
    let size = usize::try_from(found.metadata()?.len()).unwrap_or(usize::MAX);
    if into.len() >= MOST_FILES || size.saturating_add(used) > MOST_FILE_BYTES {
        return Err(Error::invalid(
            "source",
            "The files that the Compose file mounts from the repository are too large. There is \
             room for 4 MB and 1000 files. Copy larger ones into an image instead.",
        ));
    }
    let text = BASE64_STANDARD.encode(std::fs::read(found)?);
    into.insert(name.to_owned(), text.into());
    Ok(())
}

/// A pasted project can have a Dockerfile among its files. The paths were checked when it was
/// saved.
fn write_files(base: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    for (path, bytes) in files {
        let path = base.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

/// Otherwise nobody hears why a port from the file does not answer.
fn closed_ports(ports: &BTreeSet<(u16, bool)>) -> Option<String> {
    let shown = |(port, udp): &(u16, bool)| format!("{port}{}", if *udp { "/udp" } else { "" });
    let all: Vec<_> = ports.iter().map(shown).collect();
    let (all, stay, them) = match all.len() {
        0 => return None,
        1 => (format!("Port {}", all[0]), "stays", "it"),
        _ => (format!("Ports {}", all.join(", ")), "stay", "them"),
    };
    Some(format!(
        "{all} of the server {stay} closed. A website does not need {them}. For anything else, turn \
         on \"Open its ports on the server\" in the settings of the project and deploy again."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_compose_files_are_named_with_colons() {
        let root = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| std::fs::write(root.path().join(path), text).unwrap();
        std::fs::create_dir(root.path().join("deploy")).unwrap();
        write("deploy/a.yaml", "services: { web: { image: a } }");
        write("b.yaml", "services: { web: { image: b } }");
        let read = |path: &str| compose_files(root.path(), Some(path));
        let (paths, text) = read("./deploy/a.yaml: b.yaml").unwrap();
        assert_eq!(paths, ["deploy/a.yaml", "b.yaml"]);
        assert_eq!(text, r#"{"services":{"web":{"image":"b"}}}"#);
        assert!(read("deploy/a.yaml:c.yaml").is_err());
        assert!(read("deploy/a.yaml:../b.yaml").is_err());
        // None of them can also be an own file, whose paths start at the folder of the first one.
        let own = |path: &str| [(path.to_owned(), Secret::from("x"))].into();
        let all = ["deploy/a.yaml", "deploy/more/b.yaml", "c.yaml"].map(str::to_owned);
        for (path, is_fine) in [("a.yaml", false), ("more/b.yaml", false), ("c.yaml", true)] {
            assert_eq!(check_names(&all, "deploy", &own(path)).is_ok(), is_fine, "{path}");
        }
        // One with such a name worked before.
        write("a:b.yaml", "x");
        assert_eq!(read("a:b.yaml").unwrap().1, "x");
    }

    #[test]
    fn a_path_from_above_is_found_in_the_repository() {
        let base = |folder: &str| Base { root: PathBuf::new(), folder: folder.to_owned() };
        let at = |folder: &str, path: &str| base(folder).at(path).ok();
        assert_eq!(at("", "conf/a").as_deref(), Some("conf/a"));
        assert_eq!(at("deploy/prod", "conf").as_deref(), Some("deploy/prod/conf"));
        assert_eq!(at("deploy/prod", "").as_deref(), Some("deploy/prod"));
        assert_eq!(at("deploy/prod", ".podnest/above/1/conf").as_deref(), Some("deploy/conf"));
        assert_eq!(at("deploy/prod", ".podnest/above/2").as_deref(), Some(""));
        assert_eq!(at("deploy/prod", ".podnest/above/3/conf"), None);
        assert_eq!(at("", ".podnest/above/1"), None);
        assert_eq!((base("").levels(), base("deploy/prod").levels()), (0, 2));
    }

    #[test]
    fn an_own_file_never_leaves_the_code() {
        let (code, away) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let secret = away.path().join("secret");
        std::fs::write(&secret, "x").unwrap();
        let root = code.path().to_owned();
        std::fs::create_dir(root.join("deploy")).unwrap();
        let link = |to: &Path, path: &str| {
            std::os::unix::fs::symlink(to, root.join("deploy").join(path)).unwrap();
        };
        link(away.path(), "folder");
        link(&secret, "file");
        let base = Base { root: root.clone(), folder: "deploy".to_owned() };
        assert!(base.write("folder/secret", b"own").is_err());
        assert!(base.write("folder", b"own").is_ok(), "in place of the link");
        for path in ["file", "new/deep/a", "new/deep/a"] {
            base.write(path, b"own").unwrap();
            assert_eq!(std::fs::read(root.join("deploy").join(path)).unwrap(), b"own");
        }
        assert_eq!(std::fs::read(secret).unwrap(), b"x");
        assert!(base.write("new", b"own").is_err(), "a folder");
        assert!(base.write("file/a", b"own").is_err());
    }

    #[test]
    fn collects_only_what_is_inside() {
        let base = tempfile::tempdir().unwrap();
        let write = |path: &str| {
            let path = base.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        for path in ["conf/a", "conf/deep/b", ".git/secret", "other"] {
            write(path);
        }
        let link = |to: &str, path: &str| {
            std::os::unix::fs::symlink(to, base.path().join(path)).unwrap();
        };
        link("../other", "conf/link");
        let get = |path: &str| {
            let mut all = BTreeMap::new();
            collect(base.path(), path, path, &mut all).map(|()| all.into_keys().collect::<Vec<_>>())
        };
        assert_eq!(get("conf").unwrap(), ["conf/a", "conf/deep/b", "conf/link"]);
        assert_eq!(get("").unwrap().len(), 4);
        assert!(get("missing").unwrap().is_empty());
        link("/etc/passwd", "conf/out");
        assert!(get("conf").is_err());
        assert!(get("conf/out").is_err());
    }
}
