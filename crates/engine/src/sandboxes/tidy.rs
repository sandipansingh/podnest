//! Ends sandboxes, and makes sure that nothing of them stays, also after a crash.

use std::collections::{BTreeSet, HashMap, HashSet};

use bollard::{
    Docker,
    query_parameters::{
        ListContainersOptionsBuilder, ListImagesOptionsBuilder, ListNetworksOptionsBuilder,
    },
};
use podnest_actions::areas::sandboxes::{OPEN, OPEN_RUNS, SandboxRules, TIDY};
use podnest_core::Result;
use podnest_db::{
    entities::{jobs, sandbox_runs, sandboxes, servers},
    kinds::{JobState, SandboxRunKind, SandboxRunState, SandboxState},
    queue::JobKind,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr},
};

use super::{SANDBOX, container, docker_error, end, find, is_missing, name_of};
use crate::{
    Engine,
    host::Host,
    work::{Every, Handler},
};

/// A start that takes longer was lost.
const LOST_AFTER_MS: i64 = 30 * 60_000;
/// How long people can read what an ended one wrote.
const KEPT_MS: i64 = 24 * 3600 * 1000;
/// And how many of them, for each team.
const KEPT: usize = 20;

inventory::submit! {
    Every { name: "sandboxes", seconds: 10, run: |engine| Box::pin(async move {
        tidy_all(&engine).await
    }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Sandbox,
        name: TIDY,
        run: |engine, job, _stop| Box::pin(async move {
            tidy(&engine, &job.server_id).await?;
            // Without the ID of a sandbox, the rules have changed.
            if job.payload["id"].as_str().is_none_or(str::is_empty) {
                remove_images(&engine, &job.server_id).await?;
            }
            Ok(())
        }),
    }
}

/// Every server where a sandbox can be. An install without any does nothing here.
async fn tidy_all(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let rows = sandboxes::Entity::find().all(db).await?;
    let mut places: BTreeSet<String> = rows.into_iter().map(|row| row.server_id).collect();
    let rules = SandboxRules::read(db).await?;
    if rules.enabled && servers::Entity::find_by_id(&rules.server_id).one(db).await?.is_some() {
        places.insert(rules.server_id);
    }
    if places.is_empty() {
        return Ok(());
    }
    for server_id in places {
        // One that does not answer must not hold up the others.
        if let Err(error) = tidy(engine, &server_id).await {
            tracing::warn!("sandboxes on the server {server_id}: {error}");
        }
    }
    forget_old(engine).await
}

/// Ends what is over on a server, and removes every container and network without a sandbox.
pub async fn tidy(engine: &Engine, server_id: &str) -> Result<()> {
    let host = engine.host(server_id).await?;
    let [docker, _] = host.for_sandboxes().await?;
    // Before the rows, so that nothing in this list is newer than its row.
    let there = found(&docker).await?;
    let rows = sandboxes::Entity::find()
        .filter(sandboxes::Column::ServerId.eq(server_id))
        .filter(sandboxes::Column::State.is_in(OPEN))
        .all(engine.cx.db.read())
        .await?;
    let now = engine.cx.clock.now_ms();
    let open: HashSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let mut problem = Ok(());
    for id in there.iter().filter(|id| !open.contains(id.as_str())) {
        problem = problem.and(container::remove(&docker, id).await);
    }
    for row in &rows {
        problem = problem.and(look_at(engine, &docker, row, now).await);
    }
    problem
}

async fn look_at(engine: &Engine, docker: &Docker, row: &sandboxes::Model, now: i64) -> Result<()> {
    match row.state {
        SandboxState::Running if row.ends_at.is_none_or(|at| at <= now) => {
            end(engine, &row.id, "Its time was over.").await?;
        }
        SandboxState::Running => {
            let found = match docker.inspect_container(&name_of(&row.id), None).await {
                Ok(found) => found.state.and_then(|state| state.running),
                Err(error) if is_missing(&error) => None,
                Err(error) => return Err(docker_error(error)),
            };
            if found == Some(true) {
                return Ok(());
            }
            let why = "It ended by itself. This happens when it needs too much memory, or when the \
                       server or Docker restarts.";
            end(engine, &row.id, why).await?;
        }
        SandboxState::Waiting if now - row.created_at > LOST_AFTER_MS => {
            end(engine, &row.id, "It could not start.").await?;
        }
        SandboxState::Waiting => return Ok(()),
        SandboxState::Ending | SandboxState::Ended => {}
    }
    container::remove(docker, &row.id).await?;
    ended(engine, &row.id).await
}

/// Only when the container is gone, because until then it takes one of the places.
async fn ended(engine: &Engine, id: &str) -> Result<()> {
    let why = find(engine, id).await?.and_then(|row| row.message).unwrap_or_default();
    let now = engine.cx.clock.now_ms();
    let tx = engine.cx.db.begin_write().await?;
    sandboxes::Entity::update_many()
        .col_expr(sandboxes::Column::State, Expr::value(SandboxState::Ended))
        .col_expr(sandboxes::Column::EndedAt, Expr::value(now))
        .col_expr(sandboxes::Column::NetworkSubnet, Expr::value(None::<String>))
        .filter(sandboxes::Column::Id.eq(id))
        .filter(sandboxes::Column::State.eq(SandboxState::Ending))
        .exec(&*tx)
        .await?;
    sandbox_runs::Entity::update_many()
        .col_expr(sandbox_runs::Column::State, Expr::value(SandboxRunState::Failed))
        .col_expr(
            sandbox_runs::Column::Message,
            Expr::value(format!("The sandbox ended. {why}").trim_end().to_owned()),
        )
        .col_expr(sandbox_runs::Column::Input, Expr::value(None::<String>))
        .col_expr(sandbox_runs::Column::FinishedAt, Expr::value(now))
        .filter(sandbox_runs::Column::SandboxId.eq(id))
        .filter(sandbox_runs::Column::State.is_in(OPEN_RUNS))
        .exec(&*tx)
        .await?;
    // They can be large.
    sandbox_runs::Entity::update_many()
        .col_expr(sandbox_runs::Column::Output, Expr::value(None::<String>))
        .filter(sandbox_runs::Column::SandboxId.eq(id))
        .filter(sandbox_runs::Column::Kind.eq(SandboxRunKind::Read))
        .exec(&*tx)
        .await?;
    tx.commit().await
}

/// The IDs of all sandboxes that have a container or a network.
async fn found(docker: &Docker) -> Result<BTreeSet<String>> {
    let ours = HashMap::from([("label", vec![SANDBOX])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&ours).build();
    let containers = docker.list_containers(Some(options)).await.map_err(docker_error)?;
    let options = ListNetworksOptionsBuilder::default().filters(&ours).build();
    let networks = docker.list_networks(Some(options)).await.map_err(docker_error)?;
    let labels = containers.into_iter().filter_map(|container| container.labels);
    let labels = labels.chain(networks.into_iter().filter_map(|network| network.labels));
    let ids = labels.filter_map(|mut labels| labels.remove(SANDBOX));
    // Never by a label alone: the names of Podnest's own parts begin like those of sandboxes.
    Ok(ids.filter(|id| id.starts_with("sbx_")).collect())
}

/// Removes the images that are not allowed any more, or all when sandboxes are off or elsewhere.
async fn remove_images(engine: &Engine, server_id: &str) -> Result<()> {
    let rules = SandboxRules::read(engine.cx.db.read()).await?;
    let mut wanted = HashSet::new();
    if rules.enabled && rules.server_id == server_id {
        wanted.extend(rules.images.iter().map(|image| container::image_name(image)));
    }
    let host = engine.host(server_id).await?;
    let [docker, _] = host.for_sandboxes().await?;
    let name = format!("{}*", container::IMAGES);
    let ours = HashMap::from([("reference", vec![name.as_str()])]);
    let options = ListImagesOptionsBuilder::default().filters(&ours).build();
    for image in docker.list_images(Some(options)).await.map_err(docker_error)? {
        // The same image may have other names too.
        for tag in image.repo_tags {
            if tag.starts_with(container::IMAGES) && !wanted.contains(&tag) {
                remove_image(&*host, &tag).await;
            }
        }
    }
    Ok(())
}

async fn remove_image(host: &dyn Host, tag: &str) {
    // One that a sandbox still uses stays until the rules change again.
    if let Err(error) = host.remove_image(tag).await {
        tracing::warn!("the image {tag} of sandboxes stays: {error}");
    }
}

/// Deletes the rows of old ones, and the jobs that are done.
async fn forget_old(engine: &Engine) -> Result<()> {
    let before = engine.cx.clock.now_ms() - KEPT_MS;
    let ended = sandboxes::Entity::find()
        .filter(sandboxes::Column::State.eq(SandboxState::Ended))
        .order_by_desc(sandboxes::Column::Id)
        .all(engine.cx.db.read())
        .await?;
    let mut count = HashMap::<String, usize>::new();
    let old: Vec<String> = ended
        .into_iter()
        .filter(|row| {
            let newer = count.entry(row.team_id.clone()).or_default();
            *newer += 1;
            *newer > KEPT || row.ended_at.is_none_or(|at| at < before)
        })
        .map(|row| row.id)
        .collect();
    let done = [JobState::Done, JobState::Failed, JobState::Canceled];
    let jobs_done = Condition::all()
        .add(jobs::Column::Kind.eq(JobKind::Sandbox))
        .add(jobs::Column::State.is_in(done))
        .add(jobs::Column::RunAt.lt(engine.cx.clock.now_ms() - 3600 * 1000));
    // Looking first keeps a quiet server from taking the write lock.
    let any = jobs::Entity::find().filter(jobs_done.clone()).one(engine.cx.db.read()).await?;
    if old.is_empty() && any.is_none() {
        return Ok(());
    }
    let tx = engine.cx.db.begin_write().await?;
    sandboxes::Entity::delete_many().filter(sandboxes::Column::Id.is_in(old)).exec(&*tx).await?;
    jobs::Entity::delete_many().filter(jobs_done).exec(&*tx).await?;
    tx.commit().await
}
