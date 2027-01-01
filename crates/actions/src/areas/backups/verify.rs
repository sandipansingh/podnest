//! Checking that a backup can be restored. The check itself runs in `podnest_engine::backups`, in a
//! container of its own, so it never touches the real database.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::backups,
    kinds::BackupState,
    queue::{self, JobKind, NewJob},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{REMOVE, RESTORE, Subject, find_backup, open_jobs};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// The handler of the job in `engine`. Its payload holds the `backup_id`.
pub const VERIFY: &str = "backups.verify";

/// Checks of one service run one after the other. It is not the group of the service itself,
/// because a check can take long, and nobody should have to wait for it with a restore.
pub fn verify_group(service_id: &str) -> String {
    format!("verify:{service_id}")
}

/// Whether one of these jobs checks the backup.
pub fn is_checked(jobs: &[Value], backup_id: &str) -> bool {
    jobs.iter().any(|job| job["handler"] == VERIFY && job["backup_id"] == *backup_id)
}

/// How a trial is named, apart from a check of the same backup, which may run at the same time.
pub fn trial_of(backup_id: &str) -> String {
    format!("{backup_id}-into")
}

/// Whether one of these jobs tries the backup before it goes into another service, or works on a
/// copy with this name.
pub fn is_tried(jobs: &[Value], trial: &str) -> bool {
    jobs.iter().any(|job| {
        let tries = job["handler"] == RESTORE
            && job["into"].is_string()
            && job["backup_id"].as_str().is_some_and(|id| trial_of(id) == trial);
        tries || job["trial"] == *trial
    })
}

/// Saves the job that checks a backup. The caller has checked the permission, or is Podnest itself.
pub async fn verify_later(cx: &Cx, tx: &WriteTx, id: &str, subject: &Subject) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Verify,
        payload: json!({ "handler": VERIFY, "backup_id": id }),
        server_id: subject.service.server_id.clone(),
        group_key: Some(verify_group(&subject.service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Checks a backup now, also one that was checked before.
#[derive(Serialize, Deserialize)]
pub struct VerifyBackup {
    pub id: String,
}

impl VerifyBackup {
    async fn find(&self, tx: &WriteTx) -> Result<(backups::Model, Subject)> {
        let backup = find_backup(tx, &self.id).await?;
        let gone = || Error::conflict("What this backup was made from is no longer there.");
        let service_id = backup.service_id.as_deref().ok_or_else(gone)?;
        let subject = Subject::find(&**tx, service_id).await?;
        Ok((backup, subject))
    }
}

register_action!(VerifyBackup);

#[async_trait]
impl Action for VerifyBackup {
    const NAME: &'static str = "backups.verify";
    const PERMISSION: &'static str = "backups.verify";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.find(tx).await?.1.target("backup", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (backup, subject) = self.find(tx).await?;
        if backup.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be checked."));
        }
        let jobs = open_jobs(&**tx).await?;
        if is_checked(&jobs, &self.id) {
            return Err(Error::conflict("This backup is already being checked."));
        }
        if jobs.iter().any(|job| job["handler"] == REMOVE && job["backup_id"] == *self.id) {
            return Err(Error::conflict("This backup is being deleted."));
        }
        let after = json!({ "of": subject.service.name, "check": "started" });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (_, subject) = self.find(tx).await?;
        verify_later(cx, tx, &self.id, &subject).await?;
        let reason = "A check changes nothing.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
