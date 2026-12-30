//! Backups: where they are kept, when they are made, restoring and checking them.

use axum::http::Method;
use podnest_db::kinds::{BackupReason, BackupState, JobState, StoreKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BackupStore {
    pub id: String,
    pub team_id: String,
    pub kind: StoreKind,
    pub name: String,
    /// The fields that are filled in
    pub settings: Vec<BackupStoreField>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BackupStoreField {
    /// The `id` of the field in `GET /providers`, where the kind is `backup_stores`
    pub name: String,
    pub secret: bool,
    /// Empty for a secret one, which is never shown again
    pub value: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewBackupStore {
    pub team_id: String,
    pub kind: StoreKind,
    pub name: String,
    /// The fields that `GET /providers` names
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditBackupStore {
    pub name: Option<String>,
    /// Only the fields that change. The others keep their values, and `null` empties one. If a
    /// field that is not secret changes, the secret ones must be filled in again
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BackupPlan {
    pub id: String,
    /// Empty means Podnest's own data
    pub service_id: Option<String>,
    pub store_id: String,
    /// Five cron fields: minute, hour, day of the month, month, day of the week
    pub schedule: String,
    /// Such as `Asia/Kolkata`
    pub time_zone: String,
    /// Empty means that the number of backups has no limit
    pub keep_count: Option<i64>,
    /// Empty means that their age has no limit
    pub keep_days: Option<i64>,
    pub enabled: bool,
    /// Empty while it is switched off
    pub next_run_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewBackupPlan {
    pub service_id: Option<String>,
    pub store_id: String,
    pub schedule: String,
    pub time_zone: Option<String>,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditBackupPlan {
    pub store_id: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    /// `0` takes the limit away
    pub keep_count: Option<i64>,
    /// `0` takes the limit away
    pub keep_days: Option<i64>,
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Backup {
    pub id: String,
    /// When it was started. It holds the data of this moment
    pub created_at: i64,
    /// Empty means Podnest's own data
    pub service_id: Option<String>,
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
    /// The newest check, also one that waits or runs
    pub check: Option<BackupTask>,
    /// The newest restore, also one that waits or runs
    pub restore: Option<BackupTask>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BackupTask {
    pub state: JobState,
    pub finished_at: Option<i64>,
    /// Why it could not finish
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewBackup {
    pub service_id: Option<String>,
    pub store_id: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned(later::crud::<BackupStore, NewBackupStore, EditBackupStore>(
            "/backup-stores",
            "places for backups",
        ))
        .planned(later::crud::<BackupPlan, NewBackupPlan, EditBackupPlan>(
            "/backup-plans",
            "backup schedules",
        ))
        .planned([
            later::list::<Backup>("/backups", "Backups, newest first"),
            later::change::<NewBackup, Id>(Method::POST, "/backups", "Back up now"),
            later::act::<Id>(Method::POST, "/backups/{id}/restore", "Restore a backup"),
            later::act::<Id>(
                Method::POST,
                "/backups/{id}/verify",
                "Check a backup by restoring a copy",
            ),
        ])
}
