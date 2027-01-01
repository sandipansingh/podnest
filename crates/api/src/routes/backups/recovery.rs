//! Whether everything could come back if the server is lost.

use axum::{Json, extract::State};
use podnest_actions::areas::backups::{PODNEST, Recovery, Thing, recovery};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Routes};

pub fn add(routes: Routes) -> Routes {
    routes.read(routes!(read_recovery))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BackupRecovery {
    pub state: BackupRecoveryState,
    /// When the recovery file was made, if it still fits
    pub file_made_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackupRecoveryState {
    /// Podnest itself is not backed up to a place outside the server
    NoBackup,
    /// Run `podnest-admin recovery-file` on the server, and keep what it prints somewhere else
    NoFile,
    /// The place for the backups has changed since the file was made, so make a new one
    OldFile,
    Ready,
}

/// Could everything come back if the server is lost?
#[utoipa::path(get, path = "/backup-recovery", operation_id = "read_backup_recovery",
    responses((status = 200, body = BackupRecovery)))]
async fn read_recovery(State(state): State<AppState>, caller: Caller) -> Answer<BackupRecovery> {
    let db = state.cx.db.read();
    let podnest = Thing::find(db, PODNEST, None).await?;
    caller.require("backups.read", &podnest.target("backup", ""))?;
    let (state, file_made_at) = match recovery(db).await? {
        Recovery::NoBackup => (BackupRecoveryState::NoBackup, None),
        Recovery::NoFile => (BackupRecoveryState::NoFile, None),
        Recovery::OldFile => (BackupRecoveryState::OldFile, None),
        Recovery::Ready { made_at } => (BackupRecoveryState::Ready, Some(made_at)),
    };
    Ok(Json(BackupRecovery { state, file_made_at }))
}
