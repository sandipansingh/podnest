//! Receives the files of an app from a computer, for `podnest up`.

use std::{
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path as FilePath, PathBuf},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, header},
};
use futures_util::StreamExt;
use podnest_actions::{
    ActorKind, Ref,
    areas::deploys::{LARGEST_UPLOAD, UploadDeploy, upload_file},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::kinds::DeployTrigger;
use sha2::{Digest, Sha256};
use tokio::{fs, io::AsyncWriteExt, sync::Semaphore, time::timeout};

use crate::{ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

/// Uploads that are received at the same time. More would only make each of them slower.
static ROOM: Semaphore = Semaphore::const_new(4);
/// How long the sender may be silent.
const SILENCE: Duration = Duration::from_secs(60);

/// Deploy files from a computer
///
/// The body is a gzipped tar of at most 500 MB, with paths relative to the app's folder. The app's
/// source must be `upload`.
#[utoipa::path(post, path = "/services/{id}/upload", operation_id = "post_services_id_upload",
    params(("id" = String, Path)),
    request_body(content = String, content_type = "application/gzip"),
    responses((status = 200, body = Changed<Id>)))]
pub async fn upload(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    headers: HeaderMap,
    body: Body,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = UploadDeploy::new(&id);
    action.deploy.actor_id = Some(caller.actor.id.clone());
    if caller.actor.kind != ActorKind::Person {
        action.deploy.trigger = DeployTrigger::Api;
    }
    // Nothing is received from someone who may not deploy.
    match podnest_actions::preview(&state.cx, &caller.actor, action.clone()).await {
        // Tried for real, so that the refusal is recorded.
        Err(Error::Forbidden { .. }) => return caller.change(&state, plan, action).await,
        Err(error) => return Err(error.into()),
        Ok(change) if plan.plan => return Ok(ChangeAnswer::Preview(change)),
        Ok(_) => {}
    }
    let size = headers.get(header::CONTENT_LENGTH);
    let size = size.and_then(|size| size.to_str().ok()?.parse::<u64>().ok());
    if size.is_some_and(|size| size > LARGEST_UPLOAD) {
        return Err(too_big().into());
    }
    let busy = || Error::conflict("Other uploads are running. Please try again in a moment.");
    let _room = ROOM.try_acquire().map_err(|_| busy())?;
    // Builds would be refused too. If engine is only restarting, it asks again before the build.
    let health = state.engine.health().await;
    if health.status == "disk_full" {
        return Err(Error::conflict(health.message.unwrap_or_default()).into());
    }

    let file = upload_file(&state.config.data_dir, &id, action.id());
    (action.size_bytes, action.sha256) = receive(body, &file).await?;
    let answer = caller.change(&state, PlanOnly::default(), action).await;
    if answer.is_err() {
        fs::remove_file(&file).await.ok();
    }
    answer
}

fn too_big() -> Error {
    let most = LARGEST_UPLOAD / 1024 / 1024;
    Error::invalid("source", format!("The upload is too big. It may have up to {most} MB."))
}

/// Removes a file that was not received to its end, also when the sender goes away.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// Saves the body, and returns its size and SHA-256.
async fn receive(body: Body, file: &FilePath) -> Result<(u64, String)> {
    let folder = file.parent().unwrap_or(file);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    let part = Unfinished(file.with_extension("part"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut to = fs::File::from_std(options.open(&part.0)?);

    let broke_off = || Error::invalid("source", "The upload broke off. Please send it again.");
    let (mut size, mut hash, mut start) = (0, Sha256::new(), Vec::new());
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = timeout(SILENCE, chunks.next()).await.map_err(|_| broke_off())? {
        let chunk = chunk.map_err(|_| broke_off())?;
        size += chunk.len() as u64;
        if size > LARGEST_UPLOAD {
            return Err(too_big());
        }
        if start.len() < 2 {
            start.extend(chunk.iter().take(2));
        }
        hash.update(&chunk);
        to.write_all(&chunk).await?;
    }
    if !start.starts_with(&[0x1f, 0x8b]) {
        return Err(Error::invalid("source", "The files must be sent as a gzipped tar."));
    }
    to.sync_all().await?;
    fs::rename(&part.0, file).await.internal()?;
    let hash = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    Ok((size, hash))
}
