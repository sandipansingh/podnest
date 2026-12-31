//! Receives a file with the data of a database, such as one of `pg_dump`.

use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, State},
    http::HeaderMap,
};
use podnest_actions::{
    ActorKind, Ref,
    areas::{
        backups::{BackupFromFile, LARGEST_FILE, dump_file},
        services::Found,
    },
};
use podnest_core::{Error, OrInternal};
use podnest_db::{
    entities::{backup_stores, backups},
    kinds::{BackupReason, BackupState},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, QueryTrait},
};
use serde::Deserialize;
use tokio::{fs, sync::Semaphore};
use utoipa::IntoParams;
use utoipa_axum::routes;

use crate::{
    ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
    routes::deploys::upload::{Expected, TeamPlace, receive, told_size},
};

/// Files that are received at the same time.
static ROOM: Semaphore = Semaphore::const_new(4);
/// Files of a team that `engine` did not read yet. Each one is on the disk until then.
const UNREAD_OF_A_TEAM: u64 = 3;
const FILE: Expected =
    Expected { field: "file", most: LARGEST_FILE, longest: Duration::from_secs(3 * 60 * 60) };

pub fn add(routes: Routes) -> Routes {
    routes.change::<BackupFromFile>(routes!(import))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ImportOptions {
    /// The place that keeps the backup
    store_id: String,
}

/// Make a backup from a file
///
/// The body is a file of at most 5 GB that the database's own tools made, such as `pg_dump`,
/// `mysqldump` or `mongodump --archive`. It may be gzipped. **The database does not change.** The file
/// is read in a separate container, and becomes a backup with the reason `upload`. Its `state` says how
/// far that is, and its `error` what was wrong with the file. Restore that backup to put the data into
/// the database. An AI cannot use this.
#[utoipa::path(post, path = "/databases/{id}/backup-from-file",
    operation_id = "create_backup_from_file",
    params(("id" = String, Path), ImportOptions),
    request_body(content = String, content_type = "application/octet-stream"),
    responses((status = 200, body = Changed<Id>)))]
async fn import(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Query(options): Query<ImportOptions>,
    headers: HeaderMap,
    body: Body,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = BackupFromFile::new(&service_id, options.store_id);
    // Nothing is received from someone who may not do this.
    match podnest_actions::preview(&state.cx, &caller.actor, action.clone()).await {
        // Tried for real, so that the refusal is recorded.
        Err(Error::Forbidden { .. }) => return caller.change(&state, plan, action).await,
        Err(error) => return Err(error.into()),
        Ok(change) if plan.plan => return Ok(ChangeAnswer::Preview(change)),
        Ok(_) => {}
    }
    if caller.actor.kind == ActorKind::Mcp {
        // It could not show the person who approves it what is in the file.
        return Err(Error::Forbidden { permission: "backups.create".to_owned() }.into());
    }
    let size = told_size(&headers);
    FILE.check(size)?;
    let busy = || Error::conflict("Other uploads are running. Please try again in a moment.");
    let _room = ROOM.try_acquire().map_err(|_| busy())?;
    let db = state.cx.db.read();
    let team_id = Found::find_active(db, &service_id).await?.place.project.team_id;
    let _place = TeamPlace::take(&format!("dumps of {team_id}")).ok_or_else(busy)?;
    // A backup has no team of its own, but it can only be in a store of the team.
    let stores_of_team = backup_stores::Entity::find()
        .select_only()
        .column(backup_stores::Column::Id)
        .filter(backup_stores::Column::TeamId.eq(&team_id));
    let unread = backups::Entity::find()
        .filter(backups::Column::StoreId.in_subquery(stores_of_team.into_query()))
        .filter(backups::Column::Reason.eq(BackupReason::Upload))
        .filter(backups::Column::State.is_in([BackupState::Queued, BackupState::Running]));
    if unread.count(db).await.internal()? >= UNREAD_OF_A_TEAM {
        let message = "Your team has sent 3 files that are not read yet. Wait until one is done.";
        return Err(Error::conflict(message).into());
    }

    let file = dump_file(&state.config.data_dir, &service_id, action.id());
    let received = receive(body, size.unwrap_or(0), &file, &FILE).await?;
    (action.size_bytes, action.sha256) = (received.size, received.sha256);
    let answer = if received.size == 0 {
        Err(Error::invalid("file", "The file is empty.").into())
    } else {
        caller.change(&state, PlanOnly::default(), action).await
    };
    if answer.is_err() {
        fs::remove_file(&file).await.ok();
    }
    answer
}
