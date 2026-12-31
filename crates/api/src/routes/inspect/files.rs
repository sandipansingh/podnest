//! The files in the volumes of a service.

use std::time::Duration;

use axum::{
    Json,
    body::Body as Content,
    extract::{DefaultBodyLimit, Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use podnest_actions::{
    ActorKind,
    areas::inspect::{DeleteFile, FileJob, FilePath, FoundVolume, ReadFile, WriteFile},
};
use podnest_core::{Error, Result as CoreResult, Secret};
use podnest_db::{entities::jobs, kinds::JobState, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::UtoipaMethodRouter, routes};

use super::engine;
use crate::{Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query};

/// 5 MB in base64, and some room around it.
const LARGEST_REQUEST: usize = 7 * 1024 * 1024;
/// How long an answer waits for `engine`. A change that takes longer still goes on.
const WAIT: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(150);

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Place {
    volume_id: String,
    /// From the top of the volume, such as `images/logo.png`. Empty means the top
    #[serde(default)]
    path: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FileEntry {
    pub name: String,
    /// `file`, `folder`, `link` or `other`
    pub kind: String,
    pub size_bytes: i64,
    pub changed_at: i64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Files {
    /// Folders first
    pub items: Vec<FileEntry>,
    /// `false` if the folder holds more than can be shown
    pub complete: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct NewFile {
    pub volume_id: String,
    /// The folder must exist
    pub path: String,
    /// At most 5 MB
    #[schema(value_type = String)]
    pub content_base64: Secret,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChangedFile {
    /// The volume
    pub id: String,
    /// `false` if it takes longer. The change still goes on
    pub done: bool,
}

/// The volume, if the caller has this permission there and its files can be opened.
async fn find(
    state: &AppState,
    caller: &Caller,
    permission: &str,
    (service_id, volume_id): (&str, &str),
) -> CoreResult<FoundVolume> {
    let found = FoundVolume::find(state.cx.db.read(), service_id, volume_id).await?;
    caller.require(permission, &found.target())?;
    found.check()?;
    Ok(found)
}

fn address(found: &FoundVolume, what: &str, path: &str) -> CoreResult<String> {
    let service = &found.service.service;
    let query = [
        ("volume", &*found.volume.id),
        ("environment_id", &service.environment_id),
        ("path", path),
    ];
    engine::address(&service.server_id, what, &query)
}

/// The files in a folder of a volume
#[utoipa::path(get, path = "/services/{id}/files", operation_id = "list_files",
    params(("id" = String, Path), Place), responses((status = 200, body = Files)))]
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(place): Query<Place>,
) -> Answer<Files> {
    let found = find(&state, &caller, "volumes.read", (&id, &place.volume_id)).await?;
    FilePath::folder(&place.path)?;
    let address = address(&found, "files", &place.path)?;
    Ok(Json(engine::read(&state.config.engine_socket, &address).await?))
}

/// The content of a file
///
/// Files often hold passwords, so this needs the same permission as a change, and it is in the
/// history. An AI cannot use it.
#[utoipa::path(get, path = "/services/{id}/files/content", operation_id = "read_file",
    params(("id" = String, Path), Place),
    responses((status = 200, body = Vec<u8>, content_type = "application/octet-stream")))]
pub async fn content(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(place): Query<Place>,
) -> Result<Response, ApiError> {
    let found = find(&state, &caller, "volumes.update", (&id, &place.volume_id)).await?;
    if caller.actor.kind == ActorKind::Mcp {
        // Nobody approves a GET.
        let message = "An AI cannot read files, because they may hold passwords.";
        return Ok(crate::answer::error(403, "forbidden", message, None));
    }
    let path = FilePath::parse(&place.path)?;
    let address = address(&found, "files/content", path.as_str())?;
    let answer = engine::open(&state.config.engine_socket, &address).await?;
    let record = ReadFile { service_id: id, volume_id: place.volume_id, path };
    podnest_actions::run(&state.cx, &caller.actor, record).await?;
    // The file belongs to an app. It must never run as a page of Podnest.
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((headers, Content::new(answer.into_body())).into_response())
}

pub fn write_route() -> UtoipaMethodRouter<AppState> {
    let (schemas, paths, route) = routes!(write);
    (schemas, paths, route.layer(DefaultBodyLimit::max(LARGEST_REQUEST)))
}

/// Create a file, or replace its content
#[utoipa::path(post, path = "/services/{id}/files", operation_id = "write_file",
    params(("id" = String, Path)), request_body = NewFile,
    responses((status = 200, body = Changed<ChangedFile>)))]
async fn write(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewFile>,
) -> Result<ChangeAnswer<ChangedFile>, ApiError> {
    let path = FilePath::parse(&new.path)?;
    let action = WriteFile::new(id, new.volume_id, path, new.content_base64);
    finished(&state, caller.change(&state, plan, action).await?).await
}

/// Delete a file, or a folder with everything in it
#[utoipa::path(delete, path = "/services/{id}/files", operation_id = "delete_file",
    params(("id" = String, Path), Place),
    responses((status = 200, body = Changed<ChangedFile>)))]
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Query(place): Query<Place>,
) -> Result<ChangeAnswer<ChangedFile>, ApiError> {
    let path = FilePath::parse(&place.path)?;
    let action = DeleteFile { service_id: id, volume_id: place.volume_id, path };
    finished(&state, caller.change(&state, plan, action).await?).await
}

/// Waits for `engine`, so that whoever asked learns whether it worked.
async fn finished(
    state: &AppState,
    answer: ChangeAnswer<FileJob>,
) -> Result<ChangeAnswer<ChangedFile>, ApiError> {
    let Changed { value, audit_event_id } = match answer {
        ChangeAnswer::Done(changed) => changed,
        ChangeAnswer::Preview(change) => return Ok(ChangeAnswer::Preview(change)),
        ChangeAnswer::Waiting { plan_id, change } => {
            return Ok(ChangeAnswer::Waiting { plan_id, change });
        }
    };
    let start = Instant::now();
    let mut done = false;
    while !done && start.elapsed() < WAIT {
        let job = jobs::Entity::find_by_id(&value.job_id).one(state.cx.db.read()).await?;
        match job {
            Some(job) if [JobState::Failed, JobState::Canceled].contains(&job.state) => {
                let reason = job.error.unwrap_or_else(|| "It was stopped.".to_owned());
                return Err(Error::conflict(reason).into());
            }
            Some(job) if job.state != JobState::Done => sleep(LOOK_EVERY).await,
            // An old job is cleaned up at some point.
            _ => done = true,
        }
    }
    Ok(ChangeAnswer::Done(Changed { value: ChangedFile { id: value.id, done }, audit_event_id }))
}
