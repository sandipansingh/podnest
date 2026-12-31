//! Receives the files of an app from a computer, for `podnest up` and the dashboard.

use std::{
    collections::HashMap,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path as FilePath, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, header},
};
use futures_util::StreamExt;
use podnest_actions::{
    Action, ActorKind, Ref,
    areas::{
        deploys::{KEEP_FREE, LARGEST_UPLOAD, UploadDeploy, upload_file},
        services::Found,
    },
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::plans,
    kinds::{DeployTrigger, PlanState},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::AsyncWriteExt,
    sync::Semaphore,
    time::{Instant, timeout},
};

use crate::{ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

/// Uploads that are received at the same time. More would only make each of them slower.
static ROOM: Semaphore = Semaphore::const_new(4);
/// Of these, so that one team cannot keep out the others.
const ROOM_OF_A_TEAM: usize = 2;
/// Uploads of a team that wait for a person's approval. Each one keeps its files until then.
const WAITING_OF_A_TEAM: u64 = 5;
/// The files of an app.
const FILES: Expected = Expected {
    field: "source",
    most: LARGEST_UPLOAD,
    // The largest one needs 300 KB a second.
    longest: Duration::from_secs(30 * 60),
};
/// How long the sender may be silent.
const SILENCE: Duration = Duration::from_secs(60);

/// What is known about an upload before it comes.
pub(in crate::routes) struct Expected {
    /// The one that an error names.
    pub field: &'static str,
    pub most: u64,
    pub longest: Duration,
}

impl Expected {
    pub fn check(&self, size: Option<u64>) -> Result<()> {
        let most = self.most / 1024 / 1024;
        if size.is_some_and(|size| size > self.most) {
            let message = format!("The upload is too big. It may have up to {most} MB.");
            return Err(Error::invalid(self.field, message));
        }
        Ok(())
    }
}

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
    let size = told_size(&headers);
    FILES.check(size)?;
    let busy = || Error::conflict("Other uploads are running. Please try again in a moment.");
    let _room = ROOM.try_acquire().map_err(|_| busy())?;
    let db = state.cx.db.read();
    let team_id = Found::find_active(db, &id).await?.place.project.team_id;
    let _place = TeamPlace::take(&team_id).ok_or_else(busy)?;
    let waiting = plans::Entity::find()
        .filter(plans::Column::TeamId.eq(&team_id))
        .filter(plans::Column::Action.eq(UploadDeploy::NAME))
        .filter(plans::Column::State.eq(PlanState::Waiting))
        .filter(plans::Column::ExpiresAt.gt(state.cx.clock.now_ms()));
    if waiting.count(db).await? >= WAITING_OF_A_TEAM {
        return Err(Error::conflict(
            "Too many uploads wait for approval. Approve or reject them first.",
        )
        .into());
    }

    let file = upload_file(&state.config.data_dir, &id, action.id());
    let received = receive(body, size.unwrap_or(0), &file, &FILES).await?;
    (action.size_bytes, action.sha256) = (received.size, received.sha256);
    if !received.start.starts_with(&[0x1f, 0x8b]) {
        fs::remove_file(&file).await.ok();
        return Err(Error::invalid("source", "The files must be sent as a gzipped tar.").into());
    }
    let answer = caller.change(&state, PlanOnly::default(), action).await;
    if answer.is_err() {
        fs::remove_file(&file).await.ok();
    }
    answer
}

/// The size that the sender told.
pub(in crate::routes) fn told_size(headers: &HeaderMap) -> Option<u64> {
    headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// Whether this many bytes more leave enough of the disk free.
fn check_room(folder: &FilePath, more: u64) -> Result<()> {
    let disk = rustix::fs::statvfs(folder).internal()?;
    if disk.f_bavail * disk.f_frsize >= KEEP_FREE + more {
        return Ok(());
    }
    Err(Error::conflict("The server's disk is almost full. Free some space and try again."))
}

static UPLOADING: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

/// One of the uploads that a team may send at the same time.
pub(in crate::routes) struct TeamPlace(String);

impl TeamPlace {
    pub fn take(team_id: &str) -> Option<Self> {
        let mut all = UPLOADING.lock().unwrap_or_else(PoisonError::into_inner);
        let count = all.entry(team_id.to_owned()).or_default();
        if *count >= ROOM_OF_A_TEAM {
            return None;
        }
        *count += 1;
        Some(Self(team_id.to_owned()))
    }
}

impl Drop for TeamPlace {
    fn drop(&mut self) {
        let mut all = UPLOADING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = all.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.0);
            }
        }
    }
}

/// Removes a file that was not received to its end, also when the sender goes away.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// What was saved.
pub(in crate::routes) struct Received {
    pub size: u64,
    pub sha256: String,
    /// The first bytes, which tell what it is.
    pub start: Vec<u8>,
}

/// Saves the body. `said` is the size that the sender told.
pub(in crate::routes) async fn receive(
    body: Body,
    said: u64,
    file: &FilePath,
    expected: &Expected,
) -> Result<Received> {
    let folder = file.parent().unwrap_or(file);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    check_room(folder, said)?;
    let part = Unfinished(file.with_extension("part"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut to = fs::File::from_std(options.open(&part.0)?);

    let broke_off =
        || Error::invalid(expected.field, "The upload broke off. Please send it again.");
    let (mut size, mut hash, mut start) = (0, Sha256::new(), Vec::new());
    let mut chunks = body.into_data_stream();
    let (end, mut looked) = (Instant::now() + expected.longest, 0);
    while let Some(chunk) = timeout(SILENCE, chunks.next()).await.map_err(|_| broke_off())? {
        if Instant::now() > end {
            return Err(Error::invalid(expected.field, "The upload took too long."));
        }
        let chunk = chunk.map_err(|_| broke_off())?;
        size += chunk.len() as u64;
        expected.check(Some(size))?;
        // Others fill the disk as well.
        if size - looked > 8 * 1024 * 1024 {
            check_room(folder, 0)?;
            looked = size;
        }
        if start.len() < 2 {
            start.extend(chunk.iter().take(2));
        }
        hash.update(&chunk);
        to.write_all(&chunk).await?;
    }
    to.sync_all().await?;
    fs::rename(&part.0, file).await.internal()?;
    let sha256 = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Received { size, sha256, start })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_gets_only_its_part_of_the_places() {
        let first = TeamPlace::take("a").unwrap();
        let _second = TeamPlace::take("a").unwrap();
        assert!(TeamPlace::take("a").is_none());
        assert!(TeamPlace::take("b").is_some());
        drop(first);
        assert!(TeamPlace::take("a").is_some());
    }

    #[test]
    fn the_reserve_of_the_disk_stays_free() {
        let folder = std::env::temp_dir();
        let disk = rustix::fs::statvfs(&folder).unwrap();
        let free = disk.f_bavail * disk.f_frsize;
        assert!(free > KEEP_FREE, "this test needs more than 2 GB of free disk");
        assert!(check_room(&folder, 0).is_ok());
        let error = check_room(&folder, free - KEEP_FREE / 2).unwrap_err();
        assert!(error.public_message().contains("disk"));
    }
}
