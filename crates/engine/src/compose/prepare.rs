//! Everything a version needs before the running one is touched: its file, its images.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    compose::{BuildSecret, Content, From, MOST_BYTES, StackSettings, check_file, missing_warning},
    deploys::{DeployEnv, RUNNING, is_without_cache},
    previews::is_fork,
    services::{Found, SourceSpec},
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
    count,
    missing::{self, missing},
    remove_images, save,
    version::Version,
};
use crate::{
    Engine,
    build::{BuildRequest, Method, file, folder},
    build_servers::{self, Place, Turn},
    deploy::{advance, build_memory_mb, find, log, ran_before, source, until, values},
    engine::BUILDS,
};

/// The names Docker Compose looks for, in its order.
const USUAL_NAMES: [&str; 4] =
    ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];
/// They are saved with every version.
const MOST_FILES: usize = 1000;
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
    let from = SourceSpec::find(engine.cx.db.read(), service_id).await?;
    let from = from.filter(|from| from.kind != SourceKind::Inline);

    let mut change = row.clone().into_active_model();
    let base;
    let mut content;
    if let Some(from) = &from {
        log.say("Getting the source code").await;
        let known = ran_before(engine, &row).await?;
        let get =
            source::get(engine, found, from, row.commit_sha.as_deref(), known, &[], code.path());
        let commit = until(stop, get).await?;
        for note in &commit.notes {
            log.say(note).await;
        }
        if row.commit_message.is_none() {
            change.commit_message = Set(Some(commit.message));
        }
        if !commit.branch.is_empty() {
            change.branch = Set(Some(commit.branch));
        }
        change.commit_sha = Set(Some(commit.id));
        let root = folder(code.path(), &from.root_dir)?;
        let (path, text) = compose_file(&root, settings.path.as_deref())?;
        base = folder(&root, path.rsplit_once('/').map_or("", |(folder, _)| folder))?;
        content = Content { compose: text.into(), ..Default::default() };
        collect(&base, ".env", &mut content.raw)?;
    } else {
        base = code.path().to_owned();
        content = settings.open(&engine.cx, service_id)?;
    }

    let version = Version::read(&row.id, settings.clone(), &content, values(env))?;
    let get = |name: &str| version.env.get(name).map(|value| value.expose().to_owned());
    let web = &settings.web;
    let (text, folders) = (content.compose.expose(), &settings.server_folders);
    let checked = check_file(text, web, folders, settings.open_ports, &get)?;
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
    settings.count(Some(&version.project));
    count(engine, service_id, &settings).await?;
    if settings.web.is_empty() {
        settings.web.extend(version.project.guess_web());
    }
    if from.is_some() {
        for service in version.project.services.values() {
            for file in &service.env_files {
                collect(&base, &file.path, &mut content.raw)?;
            }
            for mount in &service.mounts {
                if let From::Project(path) = &mount.from
                    && !version.project.files.contains_key(path)
                {
                    collect(&base, path, &mut content.raw)?;
                }
            }
        }
        settings.seal(&engine.cx, service_id, &content)?;
    } else {
        write_files(&base, &version.files)?;
    }
    let is_there = |path: &str| {
        version.project.files.contains_key(path) || base.join(path).symlink_metadata().is_ok()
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
        match build_servers::place(engine, found, &row, false, &*host, turn, log).await? {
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
    base: &Path,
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
                BuildSecret::Path(path) => secret_of(base, path)?,
            };
            env.insert(id.clone(), value);
        }
        let request = BuildRequest {
            source: base.to_owned(),
            root_dir: build.context.clone(),
            method: Method::Dockerfile {
                path: build.dockerfile.clone(),
                stage: build.target.clone(),
            },
            args: build.args.clone(),
            env,
            facts: BTreeMap::new(),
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
    Ok((path.to_owned(), text))
}

/// Reads a file, or a folder with everything in it. One that is missing becomes an empty folder
/// later, like Docker does it.
fn collect(base: &Path, path: &str, into: &mut BTreeMap<String, Secret>) -> Result<()> {
    let Ok(kind) = base.join(path).symlink_metadata() else { return Ok(()) };
    if kind.is_dir() {
        for entry in std::fs::read_dir(folder(base, path)?)? {
            let name = entry?.file_name();
            let name = name.to_str().filter(|name| !name.chars().any(char::is_control));
            let name = name.ok_or_else(|| {
                Error::invalid("source", format!("A file in \"{path}\" has an odd name."))
            })?;
            if name != ".git" {
                collect(base, format!("{path}/{name}").trim_start_matches('/'), into)?;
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
    into.insert(path.to_owned(), text.into());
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
fn closed_ports(ports: &BTreeSet<u16>) -> Option<String> {
    let all: Vec<_> = ports.iter().map(u16::to_string).collect();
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
            collect(base.path(), path, &mut all).map(|()| all.into_keys().collect::<Vec<_>>())
        };
        assert_eq!(get("conf").unwrap(), ["conf/a", "conf/deep/b", "conf/link"]);
        assert_eq!(get("").unwrap().len(), 4);
        assert!(get("missing").unwrap().is_empty());
        link("/etc/passwd", "conf/out");
        assert!(get("conf").is_err());
        assert!(get("conf/out").is_err());
    }
}
