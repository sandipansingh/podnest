//! Backups: the stores that keep them, the plans that make them, and restoring them.
//!
//! An action only saves what should happen, together with a job. `podnest_engine::backups` does the
//! work. Files are encrypted before they leave the server, so a store never sees the data.

mod make;
mod plans;
mod restore;
mod schedule;
mod stores;
#[cfg(test)]
mod tests;
mod verify;
mod with_deploy;

use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backup_stores, backups, jobs, services},
    kinds::{BackupReason, BackupState, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, sea_query::Expr,
    },
};
use serde_json::{Value, json};

use crate::{Cx, LOCAL_SERVER, Target, areas::databases, areas::environments::Place};

pub use make::{CreateBackup, DeleteBackup};
pub use plans::{ChangePlan, CreatePlan, DeletePlan, PlanEdit, PutBackPlan, expiry};
pub use restore::RestoreData;
pub use schedule::Schedule;
pub use stores::{
    ChangeStore, CreateStore, DeleteStore, Fields, PutBackStore, open, provider, settings,
};
pub use verify::{VERIFY, VerifyBackup, is_checked, verify_group, verify_later};
pub use with_deploy::{
    GO_BACK, GoBackWithDatabase, Mark, is_going_back, is_held_back, moment,
    refuse_while_going_back, save_before_deploy, warn_of_new_structure, ways_back,
};

/// The handlers of the jobs in `engine`. Each payload holds the `backup_id`.
pub const MAKE: &str = "backups.make";
pub const REMOVE: &str = "backups.remove";
/// Its payload also holds the `before_id`: the copy of the data from right before, which is made
/// first. It is empty if the person did not want one.
pub const RESTORE: &str = "backups.restore";

/// How long the backups of a plan stay after their service is gone, if the plan has no limit in days.
const KEEP_AFTER_SERVICE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long the copy from right before a restore is kept.
const KEEP_BEFORE_RESTORE_MS: i64 = 7 * DAY_MS;

/// A service that has something to back up, and where it belongs.
#[derive(Clone, Debug)]
pub struct Subject {
    pub service: services::Model,
    pub place: Place,
}

impl Subject {
    /// Not in the bin, and of a kind that can be backed up.
    pub async fn find(db: &impl ConnectionTrait, service_id: &str) -> Result<Self> {
        let missing = || Error::not_found("service");
        let service = services::Entity::find_by_id(service_id).one(db).await?;
        let service = service.filter(|service| service.deleted_at.is_none()).ok_or_else(missing)?;
        let place = Place::find(db, &service.environment_id).await?;
        if !place.is_active() {
            return Err(missing());
        }
        if service.kind != ServiceKind::Database {
            return Err(Error::invalid(
                "service_id",
                "Only databases can be backed up so far. Backups of volumes are planned.",
            ));
        }
        Ok(Self { service, place })
    }

    pub fn target(&self, kind: &'static str, id: &str) -> Target {
        self.place.target(kind, id)
    }

    /// Its container must run to be copied or restored.
    pub fn check_running(&self) -> Result<()> {
        if databases::Settings::read(&self.service)?.stopped {
            return Err(Error::conflict("This database is stopped. Start it first."));
        }
        Ok(())
    }
}

/// What to back up, and why.
#[derive(Clone, Debug)]
pub struct NewBackup {
    pub service_id: String,
    pub store_id: String,
    pub plan_id: Option<String>,
    pub reason: BackupReason,
    /// Empty keeps it until somebody deletes it, or its plan has enough newer ones.
    pub expires_at: Option<i64>,
}

/// Saves a new backup together with the job that makes it, and returns its ID. The caller has
/// checked the permission, or is Podnest itself.
pub async fn enqueue(cx: &Cx, tx: &WriteTx, new: NewBackup) -> Result<String> {
    let id = new_id("bak");
    enqueue_as(cx, tx, &id, new).await?;
    Ok(id)
}

async fn enqueue_as(cx: &Cx, tx: &WriteTx, id: &str, new: NewBackup) -> Result<()> {
    let subject = Subject::find(&**tx, &new.service_id).await?;
    insert(tx, id, new, &subject).await?;
    let job = NewJob {
        kind: JobKind::Backup,
        payload: json!({ "handler": MAKE, "backup_id": id }),
        server_id: subject.service.server_id,
        // The same as for every other change of this service, so that they never overlap.
        group_key: Some(subject.service.id),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Saves only the row. Something else must make the backup.
async fn insert(tx: &WriteTx, id: &str, new: NewBackup, subject: &Subject) -> Result<()> {
    store_of_team(&**tx, &new.store_id, &subject.place.project.team_id).await?;
    let row = backups::ActiveModel {
        id: Set(id.to_owned()),
        plan_id: Set(new.plan_id),
        service_id: Set(Some(new.service_id)),
        store_id: Set(new.store_id),
        state: Set(BackupState::Queued),
        reason: Set(new.reason),
        expires_at: Set(new.expires_at),
        ..Default::default()
    };
    backups::Entity::insert(row).exec_without_returning(&**tx).await?;
    Ok(())
}

/// A store of this team. One of another team counts as missing.
pub async fn store_of_team(
    db: &impl ConnectionTrait,
    id: &str,
    team_id: &str,
) -> Result<backup_stores::Model> {
    let store = backup_stores::Entity::find_by_id(id)
        .filter(backup_stores::Column::TeamId.eq(team_id))
        .one(db)
        .await?;
    store.ok_or_else(|| Error::invalid("store_id", "This place for backups was not found."))
}

/// Where a backup belongs. After its service was removed for good, only the team is left.
pub async fn target_of(db: &impl ConnectionTrait, backup: &backups::Model) -> Result<Target> {
    if let Some(id) = &backup.service_id
        && let Some(service) = services::Entity::find_by_id(id).one(db).await?
    {
        return Ok(Place::find(db, &service.environment_id).await?.target("backup", &backup.id));
    }
    let store = backup_stores::Entity::find_by_id(&backup.store_id).one(db).await?;
    let store = store.ok_or_else(|| Error::not_found("backup"))?;
    Ok(team_target(&store.team_id, "backup", &backup.id))
}

pub fn team_target(team_id: &str, kind: &'static str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind,
        id: Some(id.to_owned()),
    }
}

/// The payloads of all jobs that wait or run, of any kind. A backup that one of them names must
/// stay.
pub async fn open_jobs(db: &impl ConnectionTrait) -> Result<Vec<Value>> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    Ok(jobs.into_iter().map(|job| job.payload.0).collect())
}

/// Whether one of these jobs needs the backup.
pub fn is_named(jobs: &[Value], backup_id: &str) -> bool {
    jobs.iter().any(|job| job["backup_id"] == *backup_id || job["before_id"] == *backup_id)
}

async fn find_backup(tx: &WriteTx, id: &str) -> Result<backups::Model> {
    let row = backups::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("backup"))
}

/// The job that takes a file out of its store, and then forgets the backup.
pub async fn remove_later(cx: &Cx, tx: &WriteTx, backup_id: &str) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Backup,
        payload: json!({ "handler": REMOVE, "backup_id": backup_id }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Call this right before services are removed for good. Their plans go with them, so nothing counts
/// how many of their backups to keep any more: those get an end now. What a person made stays.
pub async fn service_removed(cx: &Cx, tx: &WriteTx, service_ids: &[String]) -> Result<()> {
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.is_in(service_ids))
        .all(&**tx)
        .await?;
    for plan in plans {
        let made_now = expiry(&plan, cx.clock.now_ms());
        let end = made_now.unwrap_or(cx.clock.now_ms() + KEEP_AFTER_SERVICE_MS);
        backups::Entity::update_many()
            .col_expr(backups::Column::ExpiresAt, Expr::value(end))
            .filter(backups::Column::PlanId.eq(&plan.id))
            .filter(backups::Column::ExpiresAt.is_null())
            .exec(&**tx)
            .await?;
    }
    Ok(())
}
