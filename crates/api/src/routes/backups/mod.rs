//! Backups: where they are kept, when they are made, restoring and checking them.

mod download;
mod import;
mod plans;
mod recovery;
mod stores;
mod verify;

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::backups::{
        self as area, CreateBackup, DeleteBackup, FROM_FILE_FOLDER, RestoreData, StopBackup,
        target_of,
    },
};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{backup_stores, backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState},
    sea_orm::{
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        QueryTrait,
    },
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    let routes = Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateBackup>(routes!(create))
        .change::<RestoreData>(routes!(restore))
        .change::<StopBackup>(routes!(stop))
        .change::<DeleteBackup>(routes!(delete));
    recovery::add(verify::add(plans::add(stores::add(download::add(import::add(routes))))))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Backup {
    pub id: String,
    /// When it was started. It holds the data of this moment
    pub created_at: i64,
    /// Empty for Podnest's own data, or if the service was removed for good
    pub service_id: Option<String>,
    /// The database inside a Compose project that it holds, by its name in the file. Empty means
    /// everything
    pub part: Option<String>,
    /// Whether it holds Podnest's own data. It is restored with `podnest-admin restore-server`
    // Always sent. Optional in the description, so that older programs still fit.
    #[schema(required = false)]
    pub of_podnest: bool,
    /// The address of the service it was made from, also after that is gone. Empty until the
    /// backup starts
    pub made_from: Option<String>,
    pub plan_id: Option<String>,
    pub store_id: String,
    pub state: BackupState,
    /// Why it failed
    pub error: Option<String>,
    pub size_bytes: Option<i64>,
    pub reason: BackupReason,
    /// When a copy of it was last restored to check it
    pub verified_at: Option<i64>,
    /// What was wrong with it. Empty if the check passed
    pub verify_result: Option<String>,
    pub expires_at: Option<i64>,
    /// What else the database's server held that is not in this backup, each in words, such as `the
    /// database reports`. An empty list means that nothing is missing. Empty if that is not known
    pub left_out: Option<Vec<String>>,
    /// The newest check, also one that waits or runs
    pub check: Option<BackupTask>,
    /// The newest restore, also one that waits or runs
    pub restore: Option<BackupTask>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BackupTask {
    pub state: JobState,
    pub finished_at: Option<i64>,
    /// Why it could not finish
    pub error: Option<String>,
}

impl From<&jobs::Model> for BackupTask {
    fn from(job: &jobs::Model) -> Self {
        Self { state: job.state, finished_at: job.finished_at, error: job.error.clone() }
    }
}

impl From<backups::Model> for Backup {
    fn from(row: backups::Model) -> Self {
        let folder = |name: &String| {
            let (folder, _) = area::from_folder(name.split_once('/')?.0);
            // One that came from a file is in a folder of its own.
            Some(folder.trim_end_matches(FROM_FILE_FOLDER).to_owned())
        };
        Self {
            created_at: created_at_ms(&row.id).unwrap_or_default(),
            of_podnest: area::is_own(&row),
            made_from: row.location.as_ref().and_then(folder),
            id: row.id,
            service_id: row.service_id,
            part: row.part,
            plan_id: row.plan_id,
            store_id: row.store_id,
            state: row.state,
            error: None,
            size_bytes: row.size_bytes,
            reason: row.reason,
            verified_at: row.verified_at,
            verify_result: row.verify_result,
            expires_at: row.expires_at,
            left_out: row.left_out.as_ref().and_then(left_out),
            check: None,
            restore: None,
        }
    }
}

fn left_out(saved: &podnest_db::values::Json) -> Option<Vec<String>> {
    Vec::deserialize(&saved.0).ok()
}

/// Fills in what the jobs know: why a backup failed, its newest check and its newest restore.
async fn add_jobs(db: &impl ConnectionTrait, backups: &mut [Backup]) -> Result<()> {
    // The part after the prefix sorts by time, and a job is never older than its backup.
    let oldest = backups.iter().filter_map(|backup| backup.id.split_once('_')).map(|id| id.1);
    let Some(oldest) = oldest.min().map(|time| format!("job_{time}")) else { return Ok(()) };
    let services = backups.iter().filter_map(|backup| backup.service_id.as_deref());
    let mut groups: Vec<_> =
        services.flat_map(|id| [id.to_owned(), area::verify_group(id)]).collect();
    groups.push(area::PODNEST.to_owned());
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::Kind.is_in([JobKind::Backup, JobKind::Verify, JobKind::Restore]))
        // A restore can go into another service.
        .filter(
            Condition::any()
                .add(jobs::Column::GroupKey.is_in(groups))
                // A file that a person sent waits in the line of its server.
                .add(jobs::Column::GroupKey.starts_with(area::FILES_GROUP))
                .add(jobs::Column::Kind.eq(JobKind::Restore)),
        )
        .filter(jobs::Column::Id.gt(oldest))
        .order_by_asc(jobs::Column::Id)
        .all(db)
        .await?;
    // The newest one stays.
    let mut newest = HashMap::new();
    for job in &jobs {
        if let Some(id) = job.payload.0["backup_id"].as_str() {
            newest.insert((id, job.kind), job);
        }
    }
    for backup in backups {
        let find = |kind| newest.get(&(backup.id.as_str(), kind)).copied();
        let error = find(JobKind::Backup).and_then(|job| job.error.clone());
        let (check, restore) = (find(JobKind::Verify), find(JobKind::Restore));
        (backup.check, backup.restore) = (check.map(Into::into), restore.map(Into::into));
        backup.error = error.filter(|_| backup.state == BackupState::Failed);
    }
    Ok(())
}

/// Only those of one service, plan or place.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Only {
    service_id: Option<String>,
    plan_id: Option<String>,
    store_id: Option<String>,
}

/// Backups, newest first
#[utoipa::path(get, path = "/backups", operation_id = "list_backups", params(PageQuery, Only),
    responses((status = 200, body = Page<Backup>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(only): Query<Only>,
) -> Answer<Page<Backup>> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let ids = places.with(&caller.access, "backups.read", "backup");
    // What was removed for good belongs only to the team.
    let teams = caller.access.team_ids().into_iter();
    let teams = teams.filter(|team| {
        caller.access.allows("backups.read", &area::team_target(team, "backup", ""))
    });
    let stores = backup_stores::Entity::find()
        .select_only()
        .column(backup_stores::Column::Id)
        .filter(backup_stores::Column::TeamId.is_in(teams))
        .into_query();
    let mut rows = backups::Entity::find().filter(
        Condition::any().add(backups::Column::ServiceId.in_subquery(Places::services(ids))).add(
            Condition::all()
                .add(backups::Column::ServiceId.is_null())
                .add(backups::Column::StoreId.in_subquery(stores)),
        ),
    );
    if let Some(id) = only.service_id {
        rows = rows.filter(backups::Column::ServiceId.eq(id));
    }
    if let Some(id) = only.plan_id {
        rows = rows.filter(backups::Column::PlanId.eq(id));
    }
    if let Some(id) = only.store_id {
        rows = rows.filter(backups::Column::StoreId.eq(id));
    }
    let id_of = |row: &backups::Model| row.id.clone();
    let show = |row: backups::Model| Some(Backup::from(row));
    let mut page =
        page.read(db, rows, backups::Column::Id, Order::NewestFirst, id_of, show).await?;
    add_jobs(db, &mut page.items).await?;
    Ok(Json(page))
}

/// One backup
#[utoipa::path(get, path = "/backups/{id}", operation_id = "read_backup",
    params(("id" = String, Path)), responses((status = 200, body = Backup)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Backup> {
    let db = state.cx.db.read();
    let row = backups::Entity::find_by_id(id).one(db).await?;
    let row = row.ok_or_else(|| Error::not_found("backup"))?;
    caller.require("backups.read", &target_of(db, &row).await?)?;
    let mut backup = [Backup::from(row)];
    add_jobs(db, &mut backup).await?;
    let [backup] = backup;
    Ok(Json(backup))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewBackup {
    /// A database, or an app, Compose project or one-click service with volumes. `podnest` for Podnest's own data
    pub service_id: String,
    /// Only this database inside a Compose project, by its name in the file. Empty means everything
    pub part: Option<String>,
    pub store_id: String,
}

/// Back up now
///
/// A backup of an app, a Compose project or a one-click service holds all its volumes. It is offline
/// while they are copied, and starts again by itself. With `part`, the backup holds one database of
/// a project, and nothing goes offline.
#[utoipa::path(post, path = "/backups", operation_id = "create_backup",
    request_body = NewBackup, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewBackup>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let offline =
        area::goes_offline(state.cx.db.read(), &new.service_id, new.part.as_deref()).await?;
    let action = CreateBackup::new(new.service_id, new.store_id).only(new.part).offline(offline);
    caller.change(&state, plan, action).await
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct RestoreOptions {
    /// Do not save the data that is there now first. Only for one that is too broken to be copied,
    /// because this restore cannot be undone.
    without_copy: Option<bool>,
    /// Put the data into this service instead of the one it was made from, which may be gone. It must
    /// be of the same kind. The backup is tried first, and nothing changes if it does not fit
    into: Option<String>,
}

/// Restore a backup
///
/// The data that is there now is saved first, as a backup with the reason `before_restore`. A backup
/// of one database inside a project goes into the database with the same name, while the project runs.
#[utoipa::path(post, path = "/backups/{id}/restore", operation_id = "restore_backup",
    params(("id" = String, Path), RestoreOptions),
    responses((status = 200, body = Changed<Id>)))]
async fn restore(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Query(options): Query<RestoreOptions>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let without_copy = options.without_copy.unwrap_or(false);
    caller.change(&state, plan, RestoreData::new(id, without_copy).into_service(options.into)).await
}

/// Stop a backup that waits or runs
///
/// What is there of its file is removed. An app or project that is offline for it runs again after a
/// few seconds. Its state is then `failed`.
#[utoipa::path(post, path = "/backups/{id}/stop", operation_id = "stop_backup",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn stop(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, StopBackup { id }).await
}

/// Delete a backup for good
#[utoipa::path(delete, path = "/backups/{id}", operation_id = "delete_backup",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteBackup { id }).await
}
