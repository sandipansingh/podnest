//! Shows at the Git host where a pull request runs: the button "View deployment" at GitHub.
//!
//! It is a job of its own, because most apps at GitHub may not do it, and nobody should notice.

use podnest_actions::areas::{
    previews::{OF_BRANCH, all_details, pages},
    services::{Found, Reach, SourceSpec},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, previews},
    kinds::SourceKind,
    queue::{self, Job, JobKind, NewJob},
    sea_orm::EntityTrait,
};
use podnest_integrations::git::{LivePreview, ShownPreview};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{AGAIN_MS, host};
use crate::{Engine, work::Handler};

const HANDLER: &str = "git.shown";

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
    save(engine, &copy.service.server_id, &job, 0).await
}

async fn save(engine: &Engine, server_id: &str, job: &ShowJob, wait_ms: i64) -> Result<()> {
    let mut payload = serde_json::to_value(job).internal()?;
    payload["handler"] = json!(HANDLER);
    // One after another, or two of them could each make a new one.
    let group = format!("{HANDLER}:{}", job.preview_id);
    let tx = engine.cx.db.begin_write().await?;
    queue::cancel_waiting(&tx, &group).await?;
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
    let told = async {
        host(engine, &copy.place.project.team_id, &connection).await?.show_preview(&preview).await
    };
    match told.await {
        Ok(()) => Ok(()),
        // The app at GitHub may not do it, which is how most of them are.
        Err(Error::Invalid { .. } | Error::NotFound { .. }) => Ok(()),
        Err(error) => {
            let Some(wait) = AGAIN_MS.get(job.tries) else {
                tracing::warn!("the Git host does not show the preview {}: {error}", row.id);
                return Ok(());
            };
            save(engine, &server_id, &ShowJob { tries: job.tries + 1, ..job }, *wait).await
        }
    }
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
