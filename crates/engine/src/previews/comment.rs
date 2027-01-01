//! One comment on each pull request, which says where its preview is. Later news change the same one.
//!
//! It is a job of its own, so a preview also works if the Git host is slow or refuses comments.

use podnest_actions::areas::{
    base_domains::Bases,
    previews::{Details, OF_BRANCH, Page, Wanted, all_details, comment_on, pages, save_comment},
    services::{Found, Reach, SourceSpec, free_domain},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, previews},
    kinds::DeployState,
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::git::Comment;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Engine,
    git::{AGAIN_MS, host, show_soon},
    work::Handler,
};

const HANDLER: &str = "previews.comment";

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { write(&engine, job).await }),
    }
}

#[derive(Serialize, Deserialize)]
struct CommentJob {
    preview_id: String,
    tries: usize,
}

/// Brings the comment up to date soon, if this service is the preview of a pull request.
pub async fn tell(engine: &Engine, service_id: &str) {
    if let Err(error) = later(engine, service_id).await {
        tracing::warn!("no comment about the preview {service_id}: {error}");
    }
}

async fn later(engine: &Engine, service_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    let copy = Found::find(db, service_id).await?;
    let row = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(&copy.service.environment_id))
        .filter(previews::Column::PullRequest.ne(OF_BRANCH));
    let Some(row) = row.one(db).await? else { return Ok(()) };
    let job = CommentJob { preview_id: row.id, tries: 0 };
    save(engine, &copy.service.server_id, &job, 0).await?;
    show_soon(engine, &copy, &job.preview_id).await
}

async fn save(engine: &Engine, server_id: &str, job: &CommentJob, wait_ms: i64) -> Result<()> {
    let mut payload = serde_json::to_value(job).internal()?;
    payload["handler"] = json!(HANDLER);
    // One after another, or two of them could each write a new comment.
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

async fn write(engine: &Engine, job: Job) -> Result<()> {
    let server_id = job.server_id;
    let job: CommentJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    let Some(row) = previews::Entity::find_by_id(&job.preview_id).one(db).await? else {
        return Ok(());
    };
    let Some(details) = all_details(db, [&*row.id]).await?.remove(&row.id) else { return Ok(()) };
    if row.pull_request == OF_BRANCH || !Wanted::read(db, &row.service_id).await?.comments {
        return Ok(());
    }
    let copy = Found::find(db, &details.copy_id).await?;
    // Nobody knows which repository an image was made from.
    let source = SourceSpec::find(db, &details.copy_id).await?.filter(|_| details.tag.is_none());
    let Some((repo, connection)) = source.and_then(|it| it.repo.zip(it.connection_id)) else {
        return Ok(());
    };
    let id = comment_on(db, &row, &repo).await?;
    let Some(text) = text(engine, &row, &details, id.is_some()).await? else { return Ok(()) };
    let pull_request = u64::try_from(row.pull_request).internal()?;
    let comment = Comment { repo, pull_request, id: id.clone(), text };
    let written = async {
        host(engine, &copy.place.project.team_id, &connection).await?.comment(&comment).await
    };
    let error = match written.await {
        Ok(Some(new)) if id.as_ref() != Some(&new) => {
            return save_comment(&engine.cx, &row, &comment.repo, &new).await;
        }
        Ok(_) => return Ok(()),
        // Whoever deleted it does not want another one.
        Err(Error::NotFound { .. }) if id.is_some() => return Ok(()),
        Err(error) => error,
    };
    let Some(wait) = AGAIN_MS.get(job.tries) else {
        // Such as a connection that may not write comments.
        tracing::warn!("no comment about the preview {}: {error}", row.id);
        return Ok(());
    };
    save(engine, &server_id, &CommentJob { tries: job.tries + 1, ..job }, *wait).await
}

/// What the comment says now. `None` if there is nothing to say. The reason of a failure stays in
/// Podnest, because anyone can read a public repository.
async fn text(
    engine: &Engine,
    row: &previews::Model,
    details: &Details,
    is_there: bool,
) -> Result<Option<String>> {
    let db = engine.cx.db.read();
    let copy = Found::find(db, &details.copy_id).await?;
    // In a code span, a name cannot mention people or write anything else.
    let name = format!("`{}`", copy.service.name.replace(['`', '\n', '\r'], " ").trim());
    if row.closed_at.is_some() || copy.service.deleted_at.is_some() {
        return Ok(is_there.then(|| format!("The preview of {name} was removed.")));
    }
    if Reach::of(&copy.service) != Reach::Public {
        return Ok(is_there.then(|| format!("The preview of {name} has no address.")));
    }
    let apps_domain = engine.config.apps_domain.as_deref();
    let base = Bases::load(db).await?.of(&copy.service).map(str::to_owned);
    if base.is_none() && apps_domain.is_none() {
        return Ok(None);
    }
    let domain = base.as_deref().or(free_domain(apps_domain, &copy.service.server_id));
    let deploy = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&details.copy_id))
        .order_by_desc(deploys::Column::Number);
    let Some(deploy) = deploy.one(db).await? else { return Ok(None) };
    let commit = deploy.commit_sha.as_deref().unwrap_or(&details.commit);
    let commit = format!("`{}`", commit.chars().take(7).collect::<String>());
    let live = match &copy.service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await?,
        None => None,
    };
    let old = live.is_some();
    let pages = match domain {
        Some(domain) => pages(&copy.service, Some(live.as_ref().unwrap_or(&deploy)), domain)?,
        None => Vec::new(),
    };
    let state = match deploy.state {
        DeployState::Ready => {
            format!("{}\n\nIt shows commit {commit}.", with_pages("Ready", &pages))
        }
        DeployState::Failed | DeployState::Canceled if old => with_pages(
            &format!("Commit {commit} is not live. The version before it is still there"),
            &pages,
        ),
        DeployState::Failed | DeployState::Canceled => {
            format!("Commit {commit} could not be deployed. Podnest shows why.")
        }
        _ if old => with_pages(
            &format!("Commit {commit} is on its way. Until then, the version before it is there"),
            &pages,
        ),
        // The pages of a Compose project can be in its file, which nobody has read yet.
        _ if pages.is_empty() => format!("Commit {commit} is on its way."),
        _ => with_pages(&format!("Commit {commit} is on its way. It will be here"), &pages),
    };
    Ok(Some(format!("**Preview of {name}**\n\n{state}")))
}

/// Ends a sentence with the addresses.
fn with_pages(text: &str, pages: &[Page]) -> String {
    match pages {
        [] => format!("{text}."),
        [page] => format!("{text}: https://{}", page.address),
        // Names in a Compose file have only letters, digits, dots, dashes and underscores.
        pages => pages.iter().fold(format!("{text}:\n"), |text, Page { name, address }| {
            format!("{text}\n- `{name}`: https://{address}")
        }),
    }
}
