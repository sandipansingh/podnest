//! From a commit to a live site, in the steps of "How a deploy works" in `docs/design.md`.
//!
//! The container of a deploy has the deploy's ID as its name, see `copies.rs`. A live site is never
//! touched before the new version has passed its check.

mod above;
mod after;
pub(crate) mod alert;
mod before;
pub mod check;
pub(crate) mod checking;
pub(crate) mod copies;
pub(crate) mod ending;
pub(crate) mod facts;
pub(crate) mod files;
pub(crate) mod log;
mod pasted;
pub(crate) mod ports;
mod power;
mod rollback;
mod sleep;
pub(crate) mod source;
mod stop_first;
mod stores;
pub(crate) mod switch;
pub mod undo;
mod upload;
mod visit;

#[doc(hidden)]
pub use source::take_with_builder;

use std::{collections::BTreeMap, sync::Arc};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        databases,
        deploy_waits::apps,
        deploys::{
            DeployEnv, PORT, RUNNING, is_stopped, is_without_cache, open_env, same_image_as,
        },
        host_network, pending_changes,
        previews::{NUMBER, is_fork},
        services::{AppSettings, BuildMethod, BuildPlace, Found, Reach, SourceSpec, start_line},
        volumes,
    },
};
use podnest_core::{
    ContainerSpec, Error, Extras, Mount, Result, Secret, VolumeOwner, VolumeOwners,
};
use podnest_db::{
    entities::deploys,
    kinds::{DeployState, ServiceKind, SourceKind, VolumeKind},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    backups::with_deploy,
    build::{BuildRequest, Commit, Method, builds_dockerfile},
    build_servers::{self, Turn},
    compose,
    engine::BUILDS,
    git,
    github_builds::{self, Progress},
    gpu,
    host::Host,
    image_updates, network, patches, repo_settings, server_safety, spread,
    work::Handler,
};

pub use before::BeforeCommand;
pub(crate) use before::end_forgotten;
pub(crate) use podnest_actions::areas::deploys::port;
pub(crate) use ports::is_busy;
pub use rollback::rollback;
pub(crate) use rollback::wake;
pub use sleep::sleep_later;
pub(crate) use sleep::{GRACE_MS, stop_container, stop_if_off, stop_time, stop_version};
pub(crate) use stores::{newer_env, renew, renew_for, save_newer};
pub use switch::switch_to;
pub use upload::remove_old as remove_old_uploads;
pub(crate) use visit::{LONGEST_WAKE, person_waits, wake_again_later};

/// The label with a deploy's ID on its container.
pub const DEPLOY: &str = "dev.podnest.deploy";
/// The label with a service's ID on each of its containers.
pub const SERVICE: &str = "dev.podnest.service";

/// The label that says which volumes, files and folders a container has.
const STORAGE: &str = "dev.podnest.storage";

inventory::submit! {
    Handler {
        kind: JobKind::Deploy,
        name: "deploy",
        run: |engine, job, stop| Box::pin(async move {
            let on = job.payload[build_servers::ON].as_str();
            let refused = match apps::look(&engine.cx, &job.payload).await? {
                apps::Look::Go => None,
                apps::Look::Wait => return Ok(()),
                apps::Look::Refuse(reason) => Some(reason),
            };
            deploy_on(&engine, deploy_id(&job)?, on, refused, stop).await.map(drop)
        }),
    }
}

fn deploy_id(job: &Job) -> Result<&str> {
    job.payload["deploy_id"].as_str().ok_or_else(|| Error::not_found("deploy"))
}

/// Builds a deploy, checks it, and makes it live unless a newer one is, or automatic deploys are
/// paused. The state says how it ended, or that it waits for GitHub or
/// for a build server. An error means that this could not even be saved.
pub async fn deploy(
    engine: &Engine,
    deploy_id: &str,
    stop: CancellationToken,
) -> Result<DeployState> {
    deploy_on(engine, deploy_id, None, None, stop).await
}

/// `on` is the build server that has a place for it. `refused` says why it must not go live.
async fn deploy_on(
    engine: &Engine,
    deploy_id: &str,
    on: Option<&str>,
    refused: Option<String>,
    stop: CancellationToken,
) -> Result<DeployState> {
    let mut row = find(engine, deploy_id).await?;
    if !RUNNING.contains(&row.state) {
        return Ok(row.state);
    }
    let found = match Found::find_active(engine.cx.db.read(), &row.service_id).await {
        // Before the log starts, because it hides the values.
        Ok(found) => stores::fill(engine, &found, &row, &stop).await.map(|filled| {
            row = filled;
            found
        }),
        Err(error) => Err(error),
    };
    let env = open_env(&engine.cx, &row);
    let hidden = env.as_ref().map(values).unwrap_or_default();
    let log = log::Writer::start(engine, deploy_id, &hidden).await?;
    let result = async {
        if let Some(reason) = refused {
            return Err(Error::conflict(reason));
        }
        // Again after an interruption: what the last try left behind is in the way.
        remove_container(engine, &row).await?;
        steps(engine, &found?, row.clone(), &env?, on, &log, &stop).await
    }
    .await;
    let ended = match result {
        Ok(state) => Ok(state),
        Err(error) => failed(engine, &row, error, &log).await,
    };
    if ended.as_ref().is_ok_and(|state| !RUNNING.contains(state))
        && let Err(error) = github_builds::folder(engine, &row).remove()
    {
        tracing::warn!("the files of {deploy_id} from GitHub stay for now: {error}");
    }
    log.finish().await;
    git::tell(engine, &row.service_id, deploy_id).await;
    ended
}

async fn steps(
    engine: &Engine,
    found: &Found,
    row: deploys::Model,
    env: &DeployEnv,
    on: Option<&str>,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<DeployState> {
    let id = &row.id;
    let asked = github_builds::progress(engine, &row)?;
    let mut change = row.clone().into_active_model();
    if matches!(asked, Progress::New) {
        change.tries = Set(row.tries + 1);
        change.started_at = Set(Some(engine.cx.clock.now_ms()));
    }
    advance(engine, id, DeployState::Building, change).await?;
    if found.service.kind != ServiceKind::App {
        return crate::compose::steps(engine, found, row, env, on, log, stop).await;
    }

    let image = image_name(&row);
    let host = engine.host(&found.service.server_id).await?;
    let mut settings = AppSettings::read(&row.settings.0)?;
    let same = same_image_as(engine.cx.db.read(), &row).await?;
    let port = match asked {
        _ if let Some(same) = same => {
            log.say("Using the image of the live version, because only env vars changed").await;
            until(stop, use_image_of(engine, &*host, &same, &row, &image)).await?;
            settings.port
        }
        Progress::New => {
            match make(engine, &*host, found, &row, &mut settings, env, on, log, stop).await? {
                Built::Image { port } => port,
                Built::Later => return Ok(DeployState::Building),
            }
        }
        Progress::Waits { until } if until > engine.cx.clock.now_ms() => {
            github_builds::wait(engine, found, &row).await?;
            return Ok(DeployState::Building);
        }
        Progress::Waits { .. } => {
            return Err(Error::conflict(
                "GitHub did not send the image within 30 minutes. The log of the workflow at \
                 GitHub says why.",
            ));
        }
        Progress::Failed(reason) => return Err(Error::conflict(reason)),
        Progress::Delivered(file) => {
            log.say("Loading the image from GitHub").await;
            until(stop, github_builds::load(&*host, file, &image)).await?
        }
    };

    let own = env.get("PORT").and_then(|value| value.value.expose().parse().ok());
    settings.port = match settings.reach {
        Reach::Nobody => None,
        _ => Some(settings.port.or(own).or(port).unwrap_or(PORT)),
    };
    let mut change = row.clone().into_active_model();
    change.image = Set(Some(image));
    change.settings = Set(Json(json!(settings)));
    advance(engine, id, DeployState::Starting, change).await?;

    let row = find(engine, id).await?;
    if let Some(line) = with_deploy::wait_for_database(engine, &row, stop).await? {
        log.say(&line).await;
    }
    // Before anything of it runs. Going back to an older version takes another way, so it always works.
    let image = row.image.as_deref().unwrap_or_default();
    let allowed = server_safety::allow(engine, &*host, &found.service.server_id, image);
    if let Some(note) = until(stop, allowed).await? {
        log.say(&note).await;
    }
    if stop_first::is_on(found)
        && let Some(live) = stop_first::live_beside(engine, &*host, &row).await?
    {
        stop_first::may_replace(engine, &row, &live).await?;
    }
    before::run(engine, &*host, found, &row, log, stop).await?;
    if let Some(line) = with_deploy::before(engine, id, false, stop).await? {
        log.say(&line).await;
    }
    let held = hold(found, log, stop).await?;
    let beside = stop_first::live_beside(engine, &*host, &row).await?;
    let instead = beside.as_ref().filter(|_| stop_first::is_on(found));
    if let Some(live) = instead {
        stop_first::may_replace(engine, &row, live).await?;
        log.say("Stopping the live version first, as the settings say").await;
    }
    let started = async {
        if stop_first::is_on(found) {
            until(stop, stop_first::stop_others(engine, &*host, &row)).await?;
        }
        start_and_check(engine, &*host, found, &row, log, stop, &held).await
    };
    let live = match started.await {
        Ok(live) => live,
        Err(error) => {
            if let Some(live) = instead {
                // First, because it can still hold what the live one needs.
                remove_container(engine, &row).await?;
                log.say("Starting the live version again").await;
                stop_first::bring_back(engine, live, &held).await;
            } else if beside.is_some() {
                return Err(explain_lock(engine, &row, error).await?);
            }
            return Err(error);
        }
    };
    if live {
        switch::take_ports(engine, &row, Some(&held)).await;
    }
    if let Err(error) = before::remove(&*host, &row).await {
        tracing::warn!("the command of {id} stays for now: {error}");
    }
    if live && is_stopped(engine.cx.db.read(), &found.service.id).await? {
        log.say("This version is ready, but the app is stopped. Start the app to see it").await;
    } else if live {
        log.say("This version is live").await;
        if let Some(line) = undo::says(engine, &row).await? {
            log.say(line).await;
        }
        drop(held);
        after::run(engine, &row, log, stop).await;
    } else {
        log.say("This version is ready, but not live: automatic deploys are paused, or a newer version is live").await;
    }
    Ok(DeployState::Ready)
}

/// Starts all copies of a new version, one first, and makes it live if they work. Returns whether it
/// is live now.
async fn start_and_check(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    log: &log::Writer,
    stop: &CancellationToken,
    held: &OwnedMutexGuard<()>,
) -> Result<bool> {
    let id = &row.id;
    // One alone first, so that a version that does not work is not started many times, and work that
    // an app does at its first start has no company.
    let names = copies::wanted(engine, row).await?;
    let (first, more) = names.split_at(names.len().min(1));
    if first.is_empty() {
        advance(engine, id, DeployState::Checking, row.clone().into_active_model()).await?;
        log.say("Nothing to start: only the scheduled jobs of this app run").await;
        with_deploy::after(engine, id).await;
        return switch::finish(engine, row).await;
    }
    log.say("Starting the new version").await;
    until(stop, start_these(engine, found, row, first, held)).await?;
    advance(engine, id, DeployState::Checking, row.clone().into_active_model()).await?;
    log.say(match Reach::opens_no_port(row) {
        true => "Checking that it keeps running",
        false => "Waiting for its first answer",
    })
    .await;
    let checked = until(stop, check::check(host, row));
    let checked = engine.checking.during(id, checked).await;
    with_deploy::after(engine, id).await;
    checked?;
    if !more.is_empty() {
        log.say(&format!("Starting {} copies in total", names.len())).await;
        let started = until(stop, start_these(engine, found, row, more, held)).await?;
        let checked = until(stop, check::check_all(host, row, &started));
        engine.checking.during(id, checked).await?;
    }
    spread::start(engine, found, row, log, stop).await?;

    switch::finish(engine, row).await
}

/// Adds what may help if a new version of an app with volumes crashed beside the live one.
async fn explain_lock(engine: &Engine, row: &deploys::Model, error: Error) -> Result<Error> {
    let text = error.public_message();
    let crashed = matches!(error, Error::Conflict { .. }) && text.starts_with(check::CRASHED);
    let volumes = volumes::of(engine.cx.db.read(), &row.service_id).await?;
    let shares = volumes.iter().any(|volume| volume.kind != VolumeKind::File);
    Ok(if crashed && shares {
        Error::conflict(format!("{text}\n\n{}", stop_first::HINT))
    } else {
        error
    })
}

enum Built {
    /// The image is on the server. `port` is the one it says it listens on.
    Image { port: Option<u16> },
    /// GitHub builds it, and the deploy goes on when the image is here. Or it waits for its turn on
    /// a build server.
    Later,
}

/// Gives the image of an older deploy the name of a new one. So each has its own, and cleaning up
/// after one never takes the image of the other.
async fn use_image_of(
    engine: &Engine,
    host: &dyn Host,
    older: &str,
    row: &deploys::Model,
    name: &str,
) -> Result<()> {
    let image = find(engine, older).await?.image.unwrap_or_default();
    host.name_image(&image, name).await.map_err(|error| match error {
        Error::NotFound { .. } => Error::conflict(
            "The image of the live version is not on the server any more. Deploy the app instead.",
        ),
        error => error,
    })?;
    image_updates::remember_same(engine, &row.service_id, older, &row.id).await;
    Ok(())
}

/// Downloads the image of a deploy or makes it from its source code, here or at GitHub.
#[allow(clippy::too_many_arguments)]
async fn make(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    settings: &mut AppSettings,
    env: &DeployEnv,
    on: Option<&str>,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<Built> {
    let source = SourceSpec::find(engine.cx.db.read(), &found.service.id).await?;
    let source = source.ok_or_else(|| Error::conflict("The service has no source any more."))?;
    if source.kind != SourceKind::Image {
        return build(engine, host, found, row, source, settings, env, on, log, stop).await;
    }
    log.say("Downloading the image").await;
    until(stop, async {
        image_updates::remember(engine, found, &source, &row.id).await;
        Ok(())
    })
    .await?;
    let commit = row.commit_sha.as_deref();
    let port =
        until(stop, source::take(engine, found, host, &source, commit, &image_name(row))).await?;
    Ok(Built::Image { port })
}

/// Gets the source code of a deploy and makes its image, or lets GitHub make it.
/// `settings` become those of the file in the repository, if there is one.
#[allow(clippy::too_many_arguments)]
async fn build(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    source: SourceSpec,
    settings: &mut AppSettings,
    env: &DeployEnv,
    on: Option<&str>,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<Built> {
    let elsewhere = settings.build_on == BuildPlace::BuildServer;
    let mut place = None;
    if elsewhere {
        // Before the code is fetched, which would be for nothing.
        place = build_servers::place(engine, found, row, true, host, Turn::Job(on), log).await?;
        if place.is_none() {
            return Ok(Built::Later);
        }
    }
    // Kept next to the database, because `/tmp` is small in engine's container.
    let folder = engine.config.data_dir.join(BUILDS);
    tokio::fs::create_dir_all(&folder).await?;
    let code = tempfile::tempdir_in(&folder)?;
    // Those of this version that the app may still use.
    let now = AppSettings::read(&found.service.settings.0)?.submodules;
    let mut submodules = settings.submodules.clone();
    submodules.retain(|named| now.contains(named));
    // A stranger's code could take them with it.
    if !submodules.is_empty() && is_fork(engine.cx.db.read(), &row.service_id).await? {
        log.say("The code of a fork gets no private submodules").await;
        submodules.clear();
    }
    // A person may have changed the source since then, but these files were sent for this deploy.
    let is_pasted = source.kind == SourceKind::Inline && !upload::has_own(engine, row);
    let commit = if is_pasted {
        if row.commit_sha.is_some() {
            let message = "This app is built from a pasted Dockerfile, which has no commits.";
            return Err(Error::invalid("commit_sha", message));
        }
        log.say("Reading the pasted Dockerfile").await;
        engine.host(LOCAL_SERVER).await?.disk().await?.check_room_for_build()?;
        let message = pasted::get(engine, row, settings, code.path()).await?;
        Commit { message, ..Default::default() }
    } else if source.kind == SourceKind::Upload || upload::has_own(engine, row) {
        if row.commit_sha.is_some() {
            return Err(Error::invalid("commit_sha", "This app gets files, not commits."));
        }
        log.say("Unpacking the files").await;
        // They are unpacked on Podnest's own server, wherever the app runs.
        engine.host(LOCAL_SERVER).await?.disk().await?.check_room_for_build()?;
        Commit { message: upload::get(engine, row, code.path()).await?, ..Default::default() }
    } else {
        log.say("Getting the source code").await;
        let known = ran_before(engine, row).await?;
        let commit = row.commit_sha.as_deref();
        let get = async {
            let private = source::submodules(engine, found, &submodules).await?;
            let way =
                source::Fetching { trusted: known, private: &private, keep_git: settings.keep_git };
            source::get(engine, found, &source, commit, way, code.path()).await
        };
        until(stop, get).await?
    };
    for note in &commit.notes {
        log.say(note).await;
    }
    let mut change = row.clone().into_active_model();
    if !is_pasted {
        let expected = repo_settings::expected(code.path(), &source.root_dir);
        change.expected_env = Set(Some(Json(json!(expected))));
    }
    if row.commit_message.is_none() {
        change.commit_message = Set(Some(commit.message));
    }
    if !commit.branch.is_empty() {
        change.branch = Set(Some(commit.branch));
    }
    let (has_commit, in_lfs) = (!commit.id.is_empty(), commit.in_lfs);
    if has_commit {
        change.commit_sha = Set(Some(commit.id));
    }
    advance(engine, &row.id, DeployState::Building, change).await?;
    git::tell(engine, &row.service_id, &row.id).await;

    if let Some(patch) = &settings.patch {
        patches::apply(code.path(), patch).await?;
        log.say("The patch is applied").await;
    }
    if let Some(hint) = above::hint(code.path(), &source.root_dir) {
        log.say(&hint).await;
    }
    let names = repo_settings::apply(code.path(), &source.root_dir, settings)?;
    if !names.is_empty() {
        log.say(&format!("From {}: {}", repo_settings::FILE, names.join(", "))).await;
    }
    if settings.keep_git && has_commit {
        let inside = source.root_dir.trim_matches(['.', '/']);
        let folder = code.path().join(inside);
        if !builds_dockerfile(&method(&settings.build), &folder) {
            tokio::fs::remove_dir_all(code.path().join(".git")).await?;
            log.say("The Git folder is left out, because it is only kept for a Dockerfile").await;
        } else if !inside.is_empty() {
            log.say("The Git folder is above the app's folder, so the build does not see it").await;
        }
    }
    // Uploaded files have no commit, so GitHub does not have them.
    let possible = has_commit && github_builds::is_possible(&source);
    let mut wanted = settings.build_on == BuildPlace::Github;
    let mut in_dockerfile = !settings.base_images.is_empty();
    // A stranger's Dockerfile could take the private images with it.
    if in_dockerfile && is_fork(engine.cx.db.read(), &row.service_id).await? {
        log.say("The code of a fork gets no private base images").await;
        in_dockerfile = false;
    }
    if in_dockerfile && wanted {
        log.say("GitHub has no login for the private base images, so this server builds it").await;
        wanted = false;
    }
    if wanted && !submodules.is_empty() {
        log.say("GitHub has no login for the private submodules, so this server builds it").await;
        wanted = false;
    }
    if wanted && in_lfs {
        log.say("GitHub's machine would not get the files in Git LFS, so this server builds it")
            .await;
        wanted = false;
    }
    if wanted && !possible {
        log.say("GitHub can only build a branch of the repository, so this server builds it").await;
    }
    if wanted && possible {
        drop(code);
        // The deploy goes on without the code, so it must remember what the file there says.
        let mut change = find(engine, &row.id).await?.into_active_model();
        change.settings = Set(Json(json!(settings)));
        advance(engine, &row.id, DeployState::Building, change).await?;
        let row = find(engine, &row.id).await?;
        let mut facts = facts::of(engine, found, &row, env).await?;
        facts.extend(facts::commands(settings, env, log).await);
        let ask = github_builds::ask(engine, found, &row, &source, settings, env, &facts, host);
        let url = until(stop, ask).await?;
        log.say(&format!("GitHub builds this version: {url}")).await;
        github_builds::wait(engine, found, &row).await?;
        return Ok(Built::Later);
    }
    if place.is_none() {
        place = build_servers::place(engine, found, row, false, host, Turn::Job(on), log).await?;
    }
    let Some(place) = place else { return Ok(Built::Later) };
    let bases = match in_dockerfile {
        true => until(stop, source::bases(engine, found, &settings.base_images)).await?,
        false => vec![],
    };
    let mut facts = facts::of(engine, found, &find(engine, &row.id).await?, env).await?;
    facts.extend(facts::commands(settings, env, log).await);
    let public = facts.iter().map(|(name, value)| (name.clone(), value.as_str().into()));
    let request = BuildRequest {
        source: code.path().to_owned(),
        root_dir: source.root_dir,
        method: if is_pasted { pasted::method(settings) } else { method(&settings.build) },
        // Not a secret, so a Dockerfile can ask for it with a plain `ARG`.
        args: env
            .get_key_value(NUMBER)
            .filter(|(_, value)| value.build_time && !value.secret)
            .map(|(name, value)| (name.clone(), value.value.expose().to_owned()))
            .into_iter()
            .collect(),
        env: env
            .iter()
            .filter(|(_, value)| value.build_time)
            .map(|(name, value)| (name.clone(), value.value.clone()))
            .chain(public)
            .collect(),
        open: Some(facts::open(env)),
        facts,
        no_cache: is_without_cache(engine.cx.db.read(), row).await?,
        login: None,
        bases,
        image: image_name(row),
        memory_mb: build_memory_mb(),
    };
    let built = place.build(engine, host, request, log, stop).await;
    let built = if is_pasted { built.map_err(pasted::explain) } else { built }?;
    Ok(Built::Image { port: built.port })
}

/// The own name of a deploy's image. Only this deploy uses it, so it can be removed with it.
pub(crate) fn image_name(row: &deploys::Model) -> String {
    format!("podnest-app/{}:{}", row.service_id, row.id)
}

/// Whether the service had a ready deploy of the same commit.
pub(crate) async fn ran_before(engine: &Engine, row: &deploys::Model) -> Result<bool> {
    let Some(commit) = &row.commit_sha else { return Ok(false) };
    let found = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&row.service_id))
        .filter(deploys::Column::CommitSha.eq(commit))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .one(engine.cx.db.read())
        .await?;
    Ok(found.is_some())
}

/// The container of a deploy, made from its own image, env vars and settings. The volumes are those
/// the app has now, because their files belong to all its versions.
pub(crate) async fn spec(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<ContainerSpec> {
    crate::server_moves::check_not_taken(engine, &found.service)?;
    let settings = AppSettings::read(&row.settings.0)?;
    let gone =
        || Error::conflict("This version is not on the server any more. Please deploy it again.");
    let saved = open_env(&engine.cx, row)?;
    let mut env = values(&saved);
    let facts = facts::of(engine, found, row, &saved).await?;
    env.extend(facts.into_iter().map(|(name, value)| (name, value.into())));
    // For a copy on one more server, `found` has that one.
    if let Some(server) = facts::server(engine, found, &saved).await? {
        env.insert(facts::SERVER.to_owned(), server.into());
    }
    if settings.reach != Reach::Nobody {
        env.insert("PORT".to_owned(), port(row).to_string().into());
    }
    let arguments = settings.arguments();
    let command = settings.start_command;
    let db = engine.cx.db.read();
    let (mut mounts, mut parts, mut server_folders) = (Vec::new(), Vec::new(), false);
    let mut owners = Vec::new();
    for volume in volumes::of(db, &found.service.id).await? {
        let source = match volume.kind {
            VolumeKind::Volume => {
                owners.extend(volumes::owner_of(&volume).map(|(user, group)| VolumeOwner {
                    volume: volume.id.clone(),
                    user,
                    group,
                }));
                volume.id
            }
            VolumeKind::Database => databases::volume_of(db, &found.service, &volume).await?,
            VolumeKind::File => {
                parts.push(files::part(volume));
                continue;
            }
            VolumeKind::Folder => {
                // Only someone with `servers.mount` can save such a row.
                let (source, read_only) =
                    volumes::server_folder_of(&volume).ok_or_else(|| Error::not_found("folder"))?;
                server_folders = true;
                mounts.push(Mount { source, target: volume.mount_path, read_only });
                continue;
            }
        };
        mounts.push(Mount { source, target: volume.mount_path, read_only: false });
    }
    let host_network = host_network::has_version(db, &found.service.id, &row.id).await?;
    if host_network {
        host_network::check_app(db, found).await?;
        // They may come from a file in the repository.
        host_network::check_settings(&row.settings.0)?;
    }
    let mut storage = format!("{mounts:?}{parts:?}");
    // Otherwise it stays as it was before volumes had owners, and before the host network.
    if !owners.is_empty() {
        storage.push_str(&format!("{owners:?}"));
    }
    if host_network {
        storage.push_str("host network");
    }
    let storage: String =
        Sha256::digest(storage).iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(ContainerSpec {
        name: row.id.clone(),
        image: row.image.clone().ok_or_else(gone)?,
        env,
        entrypoint: command.is_some().then(|| vec!["/bin/sh".into(), "-c".into()]),
        command: command.map(|command| vec![start_line(&command)]).or(arguments),
        environment_id: found.service.environment_id.clone(),
        host_network: host_network.then(|| found.service.id.clone()),
        aliases: if host_network { Vec::new() } else { vec![found.service.slug.clone()] },
        mounts,
        server_folders,
        memory_mb: settings.memory_mb,
        cpu_milli: settings.cpu_milli,
        labels: BTreeMap::from([
            (DEPLOY.to_owned(), row.id.clone()),
            (SERVICE.to_owned(), found.service.id.clone()),
            (STORAGE.to_owned(), storage),
        ]),
        restart: true,
        extras: Extras { parts, owners: VolumeOwners(owners), ..settings.docker.extras() },
        ..Default::default()
    })
}

/// Waits while the files of the app are backed up or restored. That does not begin again before the
/// guard is dropped.
async fn hold(
    found: &Found,
    log: &log::Writer,
    stop: &CancellationToken,
) -> Result<OwnedMutexGuard<()>> {
    let id = &found.service.id;
    if let Some(held) = compose::try_lock(id) {
        return Ok(held);
    }
    log.say("Waiting: Podnest works on this app now, such as copying its files for a backup").await;
    until(stop, compose::lock_soon(id)).await
}

/// Starts new containers for a deploy, in place of old ones, and lets Caddy reach them. The caller
/// shows that it holds `compose::lock` of the app.
pub(crate) async fn start(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    held: &OwnedMutexGuard<()>,
) -> Result<()> {
    let wanted = copies::wanted(engine, row).await?;
    start_these(engine, found, row, &wanted, held).await.map(drop)
}

/// The same for only some of its containers. The others stay as they are. Returns those that it
/// started: `names` may be older than a volume or a port that allows only one.
pub(crate) async fn start_these(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    names: &[String],
    _held: &OwnedMutexGuard<()>,
) -> Result<Vec<String>> {
    let storage = pending_changes::storage_now(&engine.cx, engine.cx.db.read(), found).await;
    let spec = spec(engine, found, row).await?;
    // After `spec`, so that this knows every volume that `spec` has.
    let mut wanted = copies::wanted(engine, row).await?;
    if !spec.mounts.is_empty() || !spec.extras.parts.is_empty() {
        wanted.truncate(1);
    }
    let forbidden = copies::forbidden(engine, row).await?;
    if !forbidden.is_empty() {
        copies::remove(&*engine.host(&found.service.server_id).await?, &forbidden).await?;
    }
    let (host, mut spec) = prepare(engine, found, spec).await?;
    let rows = volumes::of(engine.cx.db.read(), &found.service.id).await?;
    files::put(engine, &*host, found, &rows).await?;
    let mut names = names.to_vec();
    names.retain(|name| wanted.contains(name));
    for name in &names {
        copies::set_name(&mut spec, &row.id, name);
        host.remove(name).await?;
        if *name == row.id {
            ports::start_with(engine, &*host, found, row, spec.clone()).await.map_err(explain)?;
        } else {
            host.start(&spec).await.map_err(explain)?;
        }
    }
    if names.contains(&row.id) {
        pending_changes::save_storage(&engine.cx, row, storage).await;
    }
    Ok(names)
}

/// The same for a copy on one more server. It needs no lock, because it has no files that somebody
/// could be copying.
pub(crate) async fn start_copy(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    names: &[String],
) -> Result<()> {
    let spec = spec(engine, found, row).await?;
    if !spec.mounts.is_empty() || !spec.extras.parts.is_empty() {
        return Err(Error::conflict("An app with volumes can only run on one server."));
    }
    let (host, mut spec) = prepare(engine, found, spec).await?;
    for name in names {
        copies::set_name(&mut spec, &row.id, name);
        host.remove(name).await?;
        // Without the ports of the app: only its own server opens them.
        host.start(&spec).await.map_err(explain)?;
    }
    Ok(())
}

async fn prepare(
    engine: &Engine,
    found: &Found,
    mut spec: ContainerSpec,
) -> Result<(Arc<dyn Host>, ContainerSpec)> {
    let server = &found.service.server_id;
    let host = engine.host(server).await?;
    spec.extras.gpus = gpu::cards(engine, &*host, found).await?;
    network::ensure(&engine.cx.db, &*host, &spec.environment_id).await?;
    engine.caddy(server).await?.join(&spec.environment_id).await?;
    Ok((host, spec))
}

fn explain(error: Error) -> Error {
    match error {
        Error::NotFound { what } if what == "image" => {
            Error::conflict("This version is not on the server any more. Please deploy it again.")
        }
        error => {
            let said = error.public_message();
            // Docker says it like this.
            if said.contains("\"/bin/sh\"") && said.contains("no such file") {
                return Error::conflict(
                    "The image has no shell (/bin/sh), so it cannot run a start command. Use \
                     \"Arguments for the image's own program\" in the settings instead.",
                );
            }
            error
        }
    }
}

pub(crate) async fn find(engine: &Engine, id: &str) -> Result<deploys::Model> {
    let row = deploys::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
    row.ok_or_else(|| Error::not_found("deploy"))
}

pub(crate) fn values(env: &DeployEnv) -> BTreeMap<String, Secret> {
    env.iter().map(|(name, value)| (name.clone(), value.value.clone())).collect()
}

pub(crate) fn stopped() -> Error {
    Error::conflict("The deploy was stopped.")
}

pub(crate) async fn until<T>(
    stop: &CancellationToken,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(stopped()),
        result = work => result,
    }
}

/// Saves a step, unless the deploy was stopped in the meantime.
pub(crate) async fn advance(
    engine: &Engine,
    id: &str,
    state: DeployState,
    mut change: deploys::ActiveModel,
) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let now = deploys::Entity::find_by_id(id).one(&*tx).await?;
    let Some(now) = now.filter(|now| RUNNING.contains(&now.state)) else {
        return Err(stopped());
    };
    if state == DeployState::Failed {
        change.failed_step = Set(Some(now.state));
        alert::failed(engine, &tx, &now).await?;
    }
    change.state = Set(state);
    change.update(&*tx).await?;
    tx.commit().await
}

/// Saves why a deploy failed, and removes what it made.
async fn failed(
    engine: &Engine,
    row: &deploys::Model,
    error: Error,
    log: &log::Writer,
) -> Result<DeployState> {
    if let Error::Internal(cause) = &error {
        tracing::error!("deploy {}: {cause:#}", row.id);
    }
    let reason = log.hide_in_reason(&error.public_message());
    let mut change = row.clone().into_active_model();
    change.reason = Set(Some(reason.clone()));
    // Only the changed columns are written, so what the steps saved stays.
    let state = match advance(engine, &row.id, DeployState::Failed, change).await {
        Ok(()) => {
            log.say_hidden(&reason).await;
            DeployState::Failed
        }
        // A person stopped it, or another worker has it. Then this one may change nothing.
        Err(Error::Conflict { .. }) => find(engine, &row.id).await?.state,
        Err(error) => return Err(error),
    };
    if matches!(state, DeployState::Failed | DeployState::Canceled) {
        let row = find(engine, &row.id).await?;
        if let Err(error) = clean_up(engine, &row).await {
            tracing::warn!("what {} left behind stays for now: {error}", row.id);
        }
    }
    Ok(state)
}

async fn clean_up(engine: &Engine, row: &deploys::Model) -> Result<()> {
    remove_container(engine, row).await?;
    let service = Found::find(engine.cx.db.read(), &row.service_id).await?.service;
    let host = engine.host(&service.server_id).await?;
    before::remove(&*host, row).await?;
    host.remove_image(&image_name(row)).await?;
    spread::remove(engine, &row.service_id, std::slice::from_ref(row)).await
}

async fn remove_container(engine: &Engine, row: &deploys::Model) -> Result<()> {
    let service = Found::find(engine.cx.db.read(), &row.service_id).await?.service;
    copies::remove(&*engine.host(&service.server_id).await?, &copies::names(row)).await
}

fn method(method: &BuildMethod) -> Method {
    match method.clone() {
        BuildMethod::Auto => Method::Auto,
        BuildMethod::Dockerfile { path, stage } => Method::Dockerfile { path, stage },
        BuildMethod::Static { dir, single_page } => Method::Static { dir, single_page },
        BuildMethod::Railpack => Method::Railpack,
        BuildMethod::Nixpacks => Method::Nixpacks,
        BuildMethod::Heroku => Method::Heroku,
        BuildMethod::Paketo => Method::Paketo,
    }
}

/// For builds on Podnest's own server.
pub(crate) fn build_memory_mb() -> u64 {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = info
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.trim().trim_end_matches(" kB").parse::<u64>().ok());
    half_of_memory(total.map_or(4096, |kb| kb / 1024))
}

/// Live sites keep the other half.
pub(crate) fn half_of_memory(total_mb: u64) -> u64 {
    (total_mb / 2).clamp(1024, 8192)
}
