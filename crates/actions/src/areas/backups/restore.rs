//! Bringing the data of a backup back.

use async_trait::async_trait;
use podnest_core::{Error, Result, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::backups,
    kinds::{BackupReason, BackupState},
    queue::{self, JobKind, NewJob},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    KEEP_BEFORE_RESTORE_MS, NewBackup, REMOVE, RESTORE, Subject, Thing, find_backup, insert,
    is_own, open_jobs,
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Replaces the data of a service with that of a backup. The data that is there now is saved first,
/// unless `without_copy` is set, for a database that is too broken to be copied.
#[derive(Serialize, Deserialize)]
pub struct RestoreData {
    pub id: String,
    before_id: String,
    pub without_copy: bool,
}

impl RestoreData {
    pub fn new(backup_id: impl Into<String>, without_copy: bool) -> Self {
        Self { id: backup_id.into(), before_id: new_id("bak"), without_copy }
    }

    async fn find(&self, tx: &WriteTx) -> Result<(backups::Model, Subject)> {
        let backup = find_backup(tx, &self.id).await?;
        if is_own(&backup) {
            return Err(Error::conflict(
                "Podnest itself is restored on a new server, with podnest-admin restore-server.",
            ));
        }
        let gone = || Error::conflict("What this backup was made from is no longer there.");
        let service_id = backup.service_id.as_deref().ok_or_else(gone)?;
        let subject = Subject::find(&**tx, service_id).await?;
        Ok((backup, subject))
    }
}

register_action!(RestoreData);

#[async_trait]
impl Action for RestoreData {
    // Not `backups.restore`: the bin takes that ending for something that was deleted.
    const NAME: &'static str = "backups.restore_data";
    const PERMISSION: &'static str = "backups.restore";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.find(tx).await?.1.target("backup", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (backup, subject) = self.find(tx).await?;
        if backup.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be restored."));
        }
        subject.check_running()?;
        let jobs = open_jobs(&**tx).await?;
        for job in jobs.iter().filter(|job| job["backup_id"] == *self.id) {
            if job["handler"] == RESTORE {
                return Err(Error::conflict("This backup is already being restored."));
            }
            if job["handler"] == REMOVE {
                return Err(Error::conflict("This backup is being deleted."));
            }
        }
        let name = &subject.service.name;
        let mut warnings = vec![format!(
            "Everything that was saved in {name} after this backup is replaced. Apps that use it \
             may fail for a moment."
        )];
        warnings.push(if self.without_copy {
            "The data that is there now is NOT saved first, so this cannot be undone.".to_owned()
        } else {
            "The data that is there now is saved first and kept for 7 days.".to_owned()
        });
        if let Some(problem) = &backup.verify_result {
            warnings.push(format!("This backup failed its last check: {problem}"));
        }
        Ok(Change {
            before: json!({ "service": name }),
            after: json!({ "service": name, "data_from": created_at_ms(&self.id) }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (backup, subject) = self.find(tx).await?;
        let service = &subject.service;
        let now = cx.clock.now_ms();
        let thing = Thing::Service(Box::new(subject.clone()));
        if !self.without_copy {
            let copy = NewBackup {
                service_id: service.id.clone(),
                store_id: backup.store_id,
                plan_id: None,
                reason: BackupReason::BeforeRestore,
                expires_at: Some(now + KEEP_BEFORE_RESTORE_MS),
            };
            insert(tx, &self.before_id, copy, &thing).await?;
        }
        let before_id = (!self.without_copy).then_some(&self.before_id);
        let job = NewJob {
            kind: JobKind::Restore,
            payload: json!({ "handler": RESTORE, "backup_id": self.id, "before_id": before_id }),
            server_id: service.server_id.clone(),
            group_key: Some(service.id.clone()),
            run_at_ms: now,
        };
        queue::enqueue(tx, job).await?;
        let undo = if self.without_copy {
            Undo::Impossible { reason: "The data from before was not saved.".to_owned() }
        } else {
            Undo::Run {
                action: Self::NAME,
                args: json!(Self::new(&self.before_id, false)),
                expects: json!({ "service": service.name }),
            }
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
