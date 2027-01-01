//! Shows a deploy's state next to its commit at the Git host.
//!
//! It is a job of its own, so a host that is slow or down never holds up a deploy.

use podnest_actions::areas::services::{Found, SourceSpec};
use podnest_core::{OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, jobs, previews as previews_table},
    kinds::{DeployState, JobState, SourceKind},
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use podnest_integrations::git::{CommitState, CommitStatus, OWN_STATUS};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{AGAIN_MS, host};
use crate::{Engine, previews, work::Handler};

const HANDLER: &str = "git.report";

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { report(&engine, job).await }),
    }
}

#[derive(Serialize, Deserialize)]
struct ReportJob {
    deploy_id: String,
    tries: usize,
    /// The host shows it as running, so only its end is news.
    #[serde(default)]
    shown: bool,
}

/// A deploy that waits for GitHub has no running job. If it is stopped or a newer one takes its
/// place, nobody calls `tell`.
const LOOK_AGAIN_MS: i64 = 60_000;

/// Tells the Git host soon about the state that a deploy has by then. If that does not work, the
/// deploy goes on without it.
pub async fn tell(engine: &Engine, service_id: &str, deploy_id: &str) {
    if let Err(error) = later(engine, service_id, deploy_id).await {
        tracing::warn!("the Git host does not hear about {deploy_id}: {error}");
    }
    previews::comment::tell(engine, service_id).await;
}

/// Only what comes through a connection has a host that Podnest may write to.
async fn later(engine: &Engine, service_id: &str, deploy_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    let source = SourceSpec::find(db, service_id).await?;
    let has_host = source.is_some_and(|source| {
        matches!(source.kind, SourceKind::Git | SourceKind::Github)
            && source.connection_id.is_some()
    });
    if !has_host {
        return Ok(());
    }
    let Ok(found) = Found::find_active(db, service_id).await else { return Ok(()) };
    let report = ReportJob { deploy_id: deploy_id.to_owned(), tries: 0, shown: false };
    let tx = engine.cx.db.begin_write().await?;
    queue::cancel_waiting(&tx, &group_of(deploy_id)).await?;
    save(engine, tx, &found.service.server_id, &report, 0).await
}

/// Jobs of one group run one after another, so the last state is also the last one to arrive.
fn group_of(deploy_id: &str) -> String {
    format!("{HANDLER}:{deploy_id}")
}

/// Unless `tell` was called meanwhile. Its job knows more and must not wait.
async fn again(engine: &Engine, server_id: &str, report: &ReportJob, wait_ms: i64) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let waiting = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group_of(&report.deploy_id)))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .count(&*tx)
        .await?;
    if waiting > 0 {
        return Ok(());
    }
    save(engine, tx, server_id, report, wait_ms).await
}

async fn save(
    engine: &Engine,
    tx: WriteTx,
    server_id: &str,
    report: &ReportJob,
    wait_ms: i64,
) -> Result<()> {
    let mut payload = serde_json::to_value(report).internal()?;
    payload["handler"] = json!(HANDLER);
    let job = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group_of(&report.deploy_id)),
        run_at_ms: engine.cx.clock.now_ms() + wait_ms,
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await
}

/// Several apps can come from one repository, also with the same name. A preview has the name of its
/// app's check, because a host can only require one before a merge that is the same for every pull
/// request. That of a branch has it too: a pull request takes it over without a new deploy.
async fn check_name(engine: &Engine, found: &Found) -> Result<String> {
    let name = |found: &Found| {
        let (project, environment) = (&found.place.project.name, &found.place.environment.name);
        format!("{OWN_STATUS}{project}/{environment}/{}", found.service.name)
    };
    let db = engine.cx.db.read();
    let preview = previews_table::Entity::find()
        .filter(previews_table::Column::EnvironmentId.eq(&found.place.environment.id))
        .one(db)
        .await?;
    Ok(match preview {
        Some(row) => format!("{}/preview", name(&Found::find(db, &row.service_id).await?)),
        None => name(found),
    })
}

async fn report(engine: &Engine, job: Job) -> Result<()> {
    let job: ReportJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    let Some(deploy) = deploys::Entity::find_by_id(&job.deploy_id).one(db).await? else {
        return Ok(());
    };
    // Everything may be gone or changed since.
    let Ok(found) = Found::find_active(db, &deploy.service_id).await else { return Ok(()) };
    let source = SourceSpec::find(db, &deploy.service_id).await?;
    let Some((repo, connection)) = source.and_then(|it| it.repo.zip(it.connection_id)) else {
        return Ok(());
    };
    let Some(commit) = deploy.commit_sha else { return Ok(()) };
    // The reason of a failure stays here, because anyone can read a public repository.
    let (state, description) = match deploy.state {
        DeployState::Ready => (CommitState::Success, "Deployed"),
        DeployState::Failed => (CommitState::Failed, "The deploy failed"),
        DeployState::Canceled => (CommitState::Failed, "The deploy was canceled"),
        _ => (CommitState::Pending, "Deploying"),
    };
    let runs = matches!(state, CommitState::Pending);
    if runs && job.shown {
        return again(engine, &found.service.server_id, &job, LOOK_AGAIN_MS).await;
    }
    let place = &found.place;
    let status = CommitStatus {
        repo,
        commit,
        context: check_name(engine, &found).await?,
        state,
        description: description.to_owned(),
        url: engine
            .config
            .dashboard_domain
            .as_ref()
            .map(|domain| format!("https://{domain}/deploys/{}", deploy.id)),
    };
    let told =
        async { host(engine, &place.project.team_id, &connection).await?.report(&status).await };
    let Err(error) = told.await else {
        if !runs {
            return Ok(());
        }
        let look = ReportJob { tries: 0, shown: true, ..job };
        return again(engine, &found.service.server_id, &look, LOOK_AGAIN_MS).await;
    };
    let Some(wait) = AGAIN_MS.get(job.tries) else {
        // Such as a token that may only read.
        tracing::warn!("the Git host does not show the state of {}: {error}", deploy.id);
        return Ok(());
    };
    let next = ReportJob { tries: job.tries + 1, ..job };
    again(engine, &found.service.server_id, &next, *wait).await
}
