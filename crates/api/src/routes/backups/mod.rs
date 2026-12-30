//! Backups: where they are kept, when they are made, restoring and checking them.

use axum::http::Method;
use podnest_db::kinds::{BackupReason, BackupState, StoreKind};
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
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BackupPlan {
    pub id: String,
    /// Empty means Podnest's own data
    pub service_id: Option<String>,
    pub store_id: String,
    pub schedule: String,
    pub time_zone: String,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    pub enabled: bool,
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
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Backup {
    pub id: String,
    pub service_id: Option<String>,
    pub plan_id: Option<String>,
    pub store_id: String,
    pub state: BackupState,
    pub size_bytes: Option<i64>,
    pub reason: BackupReason,
    pub verified_at: Option<i64>,
    pub verify_result: Option<String>,
    pub expires_at: Option<i64>,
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
