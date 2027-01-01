//! Shows at the Git host where a pull request runs: the button "View deployment" at GitHub.
//!
//! It is a job of its own, because most apps at GitHub may not do it, and nobody should notice.

use std::time::Duration;

use podnest_actions::areas::{
    previews::{OF_BRANCH, all_details, pages},
    services::{Found, Reach, SourceSpec},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, jobs, previews},
    kinds::{JobState, SourceKind},
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_integrations::git::{LivePreview, ShownPreview};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::timeout;

use super::{AGAIN_MS, host};
use crate::{Engine, work::Handler};

const HANDLER: &str = "git.shown";
/// For one whole job. A GitHub server of one's own can be slow on purpose, and all teams share the few
/// places for such jobs.
const LONGEST: Duration = Duration::from_secs(60);

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { show(&engine, job).await }),
    }
}

#[derive(Serialize, Deserialize)]
struct ShowJob {
    preview_id: String,
    tries: usize,
}

/// Brings it up to date soon.
pub async fn show_soon(engine: &Engine, copy: &Found, preview_id: &str) -> Result<()> {
    let source = SourceSpec::find(engine.cx.db.read(), &copy.service.id).await?;
    if source.is_none_or(|source| source.kind != SourceKind::Github) {
        return Ok(());
    }
    let job = ShowJob { preview_id: preview_id.to_owned(), tries: 0 };
    save(engine, &copy.place.project.team_id, &copy.service.server_id, &job, 0).await
}

async fn save(
    engine: &Engine,
    team_id: &str,
    server_id: &str,
    job: &ShowJob,
    wait_ms: i64,
) -> Result<()> {
    let mut payload = serde_json::to_value(job).internal()?;
    payload["handler"] = json!(HANDLER);
    // A team has one at a time, so that it never takes all places. And two for the same preview could
    // each make a new entry.
    let group = format!("{HANDLER}:{team_id}");
    let tx = engine.cx.db.begin_write().await?;
    forget_waiting(&tx, &group, &job.preview_id).await?;
    let job = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms: engine.cx.clock.now_ms() + wait_ms,
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await
}

/// The new job takes the place of one for the same preview. Those of other previews stay.
async fn forget_waiting(tx: &WriteTx, group: &str, preview_id: &str) -> Result<()> {
    let waiting = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .all(&**tx)
        .await?;
    let same = waiting.into_iter().filter(|job| job.payload.0["preview_id"] == preview_id);
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(jobs::Column::Id.is_in(same.map(|job| job.id)))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .exec(&**tx)
        .await?;
    Ok(())
}

async fn show(engine: &Engine, job: Job) -> Result<()> {
    let server_id = job.server_id;
    let job: ShowJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    let Some(row) = previews::Entity::find_by_id(&job.preview_id).one(db).await? else {
        return Ok(());
    };
    let Some(details) = all_details(db, [&*row.id]).await?.remove(&row.id) else { return Ok(()) };
    // The entry would be for a commit that is not the team's own.
    if row.pull_request == OF_BRANCH || details.from_fork {
        return Ok(());
    }
    let copy = Found::find(db, &details.copy_id).await?;
    let source = SourceSpec::find(db, &details.copy_id).await?;
    let Some((repo, connection)) = source.and_then(|it| it.repo.zip(it.connection_id)) else {
        return Ok(());
    };
    let app = Found::find(db, &row.service_id).await?;
    let preview = ShownPreview {
        repo,
        place: format!("Preview of {}/{}", app.place.project.name, app.service.name),
        live: live(engine, &row, &copy).await?,
        id: row.id.clone(),
    };
    let team_id = &copy.place.project.team_id;
    let told = async { host(engine, team_id, &connection).await?.show_preview(&preview).await };
    match in_time(told).await {
        Ok(()) => Ok(()),
        // The app at GitHub may not do it, which is how most of them are.
        Err(Error::Invalid { .. } | Error::NotFound { .. }) => Ok(()),
        Err(error) => {
            let Some(wait) = AGAIN_MS.get(job.tries) else {
                tracing::warn!("the Git host does not show the preview {}: {error}", row.id);
                return Ok(());
            };
            save(engine, team_id, &server_id, &ShowJob { tries: job.tries + 1, ..job }, *wait).await
        }
    }
}

async fn in_time(work: impl Future<Output = Result<()>>) -> Result<()> {
    let late = |_| Err(Error::conflict("The Git host did not answer in time."));
    timeout(LONGEST, work).await.unwrap_or_else(late)
}

/// What visitors get now. While a newer version is on its way, that is still the one before.
async fn live(engine: &Engine, row: &previews::Model, copy: &Found) -> Result<Option<LivePreview>> {
    let service = &copy.service;
    let is_open = row.closed_at.is_none() && service.deleted_at.is_none();
    let Some(id) = service.live_deploy_id.as_ref().filter(|_| is_open) else { return Ok(None) };
    let Some(domain) = engine.config.apps_domain.as_ref() else { return Ok(None) };
    if Reach::of(service) != Reach::Public {
        return Ok(None);
    }
    let Some(deploy) = deploys::Entity::find_by_id(id).one(engine.cx.db.read()).await? else {
        return Ok(None);
    };
    let page = pages(service, Some(&deploy), domain)?.into_iter().next();
    Ok(page.zip(deploy.commit_sha).map(|(page, commit)| LivePreview {
        commit,
        url: format!("https://{}", page.address),
        log: engine
            .config
            .dashboard_domain
            .as_ref()
            .map(|domain| format!("https://{domain}/deploys/{id}")),
    }))
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use podnest_actions::{LOCAL_SERVER, testing::Team};
    use podnest_db::testing::both;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_host_that_never_ends_is_given_up() {
        let error = in_time(pending::<Result<()>>()).await.unwrap_err();
        assert!(error.public_message().contains("in time"));
        assert!(in_time(async { Ok(()) }).await.is_ok());
    }

    #[tokio::test]
    async fn a_new_job_replaces_only_that_of_the_same_preview() {
        both(|db| async move {
            let (cx, _) = Team::new(db).await;
            let tx = cx.db.begin_write().await.unwrap();
            for preview in ["pre_1", "pre_2"] {
                let job = NewJob {
                    kind: JobKind::Check,
                    payload: json!({ "handler": HANDLER, "preview_id": preview, "tries": 0 }),
                    server_id: LOCAL_SERVER.into(),
                    group_key: Some("group".into()),
                    run_at_ms: 0,
                };
                queue::enqueue(&tx, job).await.unwrap();
            }
            forget_waiting(&tx, "group", "pre_1").await.unwrap();
            let all = jobs::Entity::find().all(&*tx).await.unwrap();
            let left = all.iter().filter(|job| job.state == JobState::Waiting);
            let left: Vec<_> = left.map(|job| job.payload.0["preview_id"].clone()).collect();
            assert_eq!(left, [json!("pre_2")]);
        })
        .await;
    }
}
