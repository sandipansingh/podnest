//! Builds an app on GitHub's machines and only starts the image here. How it goes is described in
//! `podnest_actions::areas::github_builds`.

mod image;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use podnest_actions::{
    Actor,
    areas::{
        deploys::{DeployEnv, RUNNING, deploy_group},
        github_builds::{FOLDER, Folder, WAITS_MS, WORKFLOW, address, answered, is_waiting},
        services::{AppSettings, BuildMethod, Found, SourceSpec},
    },
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::deploys,
    kinds::SourceKind,
    queue::{self, JobKind, NewJob},
    sea_orm::EntityTrait,
};
use podnest_integrations::git::{StartWorkflow, WorkflowEnd};
use serde_json::json;

use crate::{
    Engine,
    build::{BUILDKIT_IMAGE, STATIC_DOCKERFILE, check_env, newest, static_caddyfile},
    deploy::source,
    git,
    host::Host,
    work::Every,
};

const SCRIPT: &str = include_str!("build.sh");

inventory::submit! {
    // A deploy that a person stopped has no job any more that could do this.
    Every {
        name: "github_builds.clean",
        seconds: 10 * 60,
        run: |engine| Box::pin(async move { clean(&engine).await }),
    }
}

inventory::submit! {
    Every {
        name: "github_builds.watch",
        seconds: 30,
        run: |engine| Box::pin(async move { watch(&engine).await }),
    }
}

/// How far GitHub is with a deploy.
pub(crate) enum Progress {
    /// It was not asked yet.
    New,
    Waits {
        until: i64,
    },
    Delivered(PathBuf),
    Failed(String),
}

pub(crate) fn folder(engine: &Engine, row: &deploys::Model) -> Folder {
    Folder::new(&engine.config.data_dir, row)
}

pub(crate) fn progress(engine: &Engine, row: &deploys::Model) -> Result<Progress> {
    let folder = folder(engine, row);
    if folder.image().exists() {
        return Ok(Progress::Delivered(folder.image()));
    }
    if folder.failure().exists() {
        return Ok(Progress::Failed(std::fs::read_to_string(folder.failure())?));
    }
    // Without it, a crash came before GitHub was asked, or right after. Asking again does no harm.
    let until = std::fs::read_to_string(folder.until()).ok().and_then(|text| text.parse().ok());
    Ok(until.map_or(Progress::New, |until| Progress::Waits { until }))
}

/// Whether GitHub can build the code of this app. A workflow runs only on a branch of the repository
/// itself, so the code of a fork, and of a tag, is always built here.
pub(crate) fn is_possible(source: &SourceSpec) -> bool {
    source.tag_pattern.is_none()
        && !source.branch.as_ref().is_some_and(|branch| branch.starts_with("refs/"))
}

/// Starts the build on GitHub, and returns where people can watch it. `row` must hold the commit.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ask(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    source: &SourceSpec,
    settings: &AppSettings,
    env: &DeployEnv,
    facts: &BTreeMap<String, String>,
    host: &dyn Host,
) -> Result<String> {
    let (SourceKind::Github, Some(connection), Some(repo)) =
        (source.kind, &source.connection_id, &source.repo)
    else {
        return Err(Error::conflict(
            "Only an app from a GitHub connection can be built on GitHub. Connect GitHub, or build \
             it on this server.",
        ));
    };
    let domain = engine.config.dashboard_domain.as_deref().ok_or_else(|| {
        Error::conflict("Podnest needs a domain first, so that GitHub can send it the image.")
    })?;
    check_env(env.iter().filter(|(_, var)| var.build_time).map(|(name, var)| (name, &var.value)))?;
    host.disk().await?.check_room_for_build()?;
    let runner = match host.platform().await?.as_deref() {
        Some("linux/amd64") => "ubuntu-24.04",
        Some("linux/arm64") => "ubuntu-24.04-arm",
        _ => {
            return Err(Error::conflict("GitHub has no machine for the processor of this server."));
        }
    };
    let branch = match row.branch.clone().or_else(|| source.branch.clone()) {
        Some(branch) => branch,
        None => {
            let url = source::address(engine, found, source).await?;
            newest(&url, None, source::reach(engine, found).await?).await?.branch
        }
    };
    source::is_known(engine, found, source).await?;
    save_branch(engine, row, &branch).await?;

    let commit = row.commit_sha.clone().unwrap_or_default();
    let folder = folder(engine, row);
    folder.remove()?;
    std::fs::create_dir_all(folder.path())?;
    let image = crate::deploy::image_name(row);
    std::fs::write(
        folder.script(),
        script(
            source,
            settings,
            (facts, &crate::deploy::facts::open(env)),
            &commit,
            &image,
            &engine.builder.railpack_image,
        )?,
    )?;

    let start = StartWorkflow {
        repo: repo.clone(),
        branch,
        file: WORKFLOW.to_owned(),
        inputs: BTreeMap::from([
            ("deploy".to_owned(), row.id.clone()),
            ("commit".to_owned(), commit),
            ("runner".to_owned(), runner.to_owned()),
        ]),
    };
    tracing::debug!("GitHub sends the image of {} to {}", row.id, address(domain, &row.id));
    let team = &found.place.project.team_id;
    let url = git::host(engine, team, connection).await?.start_workflow(&start).await?;
    std::fs::write(folder.run(), &url)?;
    let until = engine.cx.clock.now_ms() + WAITS_MS;
    std::fs::write(folder.until(), until.to_string())?;
    Ok(url)
}

/// `web` only believes a workflow of this branch.
async fn save_branch(engine: &Engine, row: &deploys::Model, branch: &str) -> Result<()> {
    if row.branch.as_deref() == Some(branch) {
        return Ok(());
    }
    let tx = engine.cx.db.begin_write().await?;
    let change = deploys::ActiveModel {
        id: podnest_db::sea_orm::ActiveValue::Unchanged(row.id.clone()),
        branch: podnest_db::sea_orm::ActiveValue::Set(Some(branch.to_owned())),
        ..Default::default()
    };
    deploys::Entity::update(change).exec(&*tx).await?;
    tx.commit().await
}

/// Lets the deploy go on as soon as GitHub has answered, or when it takes too long. Until then no
/// job runs, so other builds are not held up.
pub(crate) async fn wait(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<()> {
    let folder = folder(engine, row);
    let tx = engine.cx.db.begin_write().await?;
    let now = engine.cx.clock.now_ms();
    // Read inside, because `web` answers inside a change too.
    let run_at_ms = match progress(engine, row)? {
        Progress::Waits { until } if !folder.is_answered() => until,
        _ => now,
    };
    let still = deploys::Entity::find_by_id(&row.id).one(&*tx).await?;
    if !still.is_some_and(|row| RUNNING.contains(&row.state)) {
        return Ok(());
    }
    let job = NewJob {
        kind: JobKind::Deploy,
        payload: json!({ "handler": "deploy", "deploy_id": row.id }),
        server_id: found.service.server_id.clone(),
        group_key: Some(deploy_group(&found.service.id)),
        run_at_ms,
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await
}

/// Loads the image that GitHub sent, and returns the port it says it listens on.
pub(crate) async fn load(host: &dyn Host, file: PathBuf, name: &str) -> Result<Option<u16>> {
    host.disk().await?.check_room_for_build()?;
    image::load(host, file, name).await
}

/// Text that `bash` takes exactly as it is.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn script(
    source: &SourceSpec,
    settings: &AppSettings,
    (facts, open): (&BTreeMap<String, String>, &BTreeSet<String>),
    commit: &str,
    image: &str,
    railpack: &str,
) -> Result<String> {
    let (method, path) = match &settings.build {
        BuildMethod::Auto => ("auto", ""),
        BuildMethod::Dockerfile { path, .. } => ("dockerfile", path.as_str()),
        BuildMethod::Static { dir, .. } => ("static", dir.as_str()),
        BuildMethod::Railpack => ("railpack", ""),
        BuildMethod::Nixpacks | BuildMethod::Heroku | BuildMethod::Paketo => {
            return Err(Error::conflict("Nixpacks and buildpacks work only on this server."));
        }
    };
    let stage = match &settings.build {
        BuildMethod::Dockerfile { stage: Some(stage), .. } => stage.as_str(),
        _ => "",
    };
    let single_page = matches!(settings.build, BuildMethod::Static { single_page: true, .. });
    let mut script = String::new();
    for (name, value) in [
        ("commit", commit),
        ("image", image),
        ("method", method),
        ("path", path),
        ("stage", stage),
        ("root", &source.root_dir),
        ("patch", settings.patch.as_deref().unwrap_or_default()),
        ("railpack", railpack),
        ("buildkit", BUILDKIT_IMAGE),
        ("static_dockerfile", STATIC_DOCKERFILE),
        ("static_caddyfile", &static_caddyfile(single_page)),
    ] {
        script += &format!("{name}={}\n", quote(value));
    }
    let facts = facts.iter().map(|(name, value)| quote(&format!("{name}={value}")));
    script += &format!("facts=({})\n", facts.collect::<Vec<_>>().join(" "));
    let open = open.iter().map(|name| quote(name));
    script += &format!("open=({})\n", open.collect::<Vec<_>>().join(" "));
    Ok(script + SCRIPT)
}

/// The folders of all builds on GitHub, with their deploys.
async fn all(engine: &Engine) -> Result<Vec<(PathBuf, Option<deploys::Model>)>> {
    let mut all = Vec::new();
    let Ok(folders) = std::fs::read_dir(engine.config.data_dir.join(FOLDER)) else {
        return Ok(all);
    };
    for entry in folders {
        let entry = entry?;
        let id = entry.file_name().into_string().unwrap_or_default();
        let row = deploys::Entity::find_by_id(&id).one(engine.cx.db.read()).await?;
        all.push((entry.path(), row));
    }
    Ok(all)
}

async fn clean(engine: &Engine) -> Result<()> {
    for (path, row) in all(engine).await? {
        if !row.is_some_and(|row| RUNNING.contains(&row.state)) {
            std::fs::remove_dir_all(path).internal()?;
        }
    }
    Ok(())
}

/// Ends the deploys whose build ended at GitHub without an answer. The workflow waits for `web` to
/// take its answer, so one that ended will not send any more.
async fn watch(engine: &Engine) -> Result<()> {
    for row in all(engine).await?.into_iter().filter_map(|(_, row)| row) {
        // If GitHub cannot say it now, the next look or the time limit ends the deploy.
        if let Err(error) = look(engine, &row).await {
            tracing::warn!("GitHub does not say how the build of {} goes: {error}", row.id);
        }
    }
    Ok(())
}

async fn look(engine: &Engine, row: &deploys::Model) -> Result<()> {
    let folder = folder(engine, row);
    let Ok(url) = std::fs::read_to_string(folder.run()) else { return Ok(()) };
    if !is_waiting(&folder, row) {
        return Ok(());
    }
    let db = engine.cx.db.read();
    let found = Found::find_active(db, &row.service_id).await?;
    let source = SourceSpec::find(db, &row.service_id).await?;
    let Some((connection, repo)) = source.and_then(|it| Some((it.connection_id?, it.repo?))) else {
        return Ok(());
    };
    let host = git::host(engine, &found.place.project.team_id, &connection).await?;
    let Some(end) = host.ended_workflow(&repo, &url).await? else { return Ok(()) };
    let reason = match end {
        WorkflowEnd::NotStarted => {
            "GitHub ended the build before it started. Often the free build minutes of the account \
             are used up. GitHub says why"
        }
        WorkflowEnd::Canceled => "The build was canceled at GitHub",
        WorkflowEnd::Ran => "The build on GitHub ended without sending the image. Its log says why",
    };
    // The answer may have come since the first look.
    let now = deploys::Entity::find_by_id(&row.id).one(db).await?;
    if !now.is_some_and(|now| is_waiting(&folder, &now)) {
        return Ok(());
    }
    let leave = || std::fs::write(folder.failure(), format!("{reason}: {url}"));
    let actor = Actor::system("github");
    answered(&engine.cx, &actor, &folder, &row.id, "deploys.github_failed", leave).await
}
