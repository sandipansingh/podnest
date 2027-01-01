//! Bringing the data of a backup back.

use async_trait::async_trait;
use podnest_core::{Error, Result, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::{backups, databases, services},
    kinds::{BackupReason, BackupState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    KEEP_BEFORE_RESTORE_MS, NewBackup, REMOVE, RESTORE, Subject, Thing, find_backup, insert,
    is_own, open_jobs, target_of,
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo, areas::compose::needs_inside, register_action,
};

const ACCOUNTS: &str = "The accounts of the database and their passwords stay as they are now. If one is \
                        no longer there, PostgreSQL gets it back without a password, and the others do \
                        not get it back.";

/// Replaces the data of a service with that of a backup. The data that is there now is saved first,
/// unless `without_copy` is set, for a database that is too broken to be copied.
#[derive(Serialize, Deserialize)]
pub struct RestoreData {
    pub id: String,
    before_id: String,
    pub without_copy: bool,
    /// Another service that gets the data, in place of the one the backup was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    into: Option<String>,
}

impl RestoreData {
    pub fn new(backup_id: impl Into<String>, without_copy: bool) -> Self {
        Self { id: backup_id.into(), before_id: new_id("bak"), without_copy, into: None }
    }

    /// Also works when the service that the backup was made from is gone.
    pub fn into_service(self, service_id: Option<String>) -> Self {
        Self { into: service_id, ..self }
    }

    /// Whether the data goes somewhere else than where it came from.
    fn moves(&self, backup: &backups::Model) -> bool {
        self.into.is_some() && self.into != backup.service_id
    }

    async fn find(&self, tx: &WriteTx) -> Result<(backups::Model, Subject)> {
        let backup = find_backup(tx, &self.id).await?;
        if is_own(&backup) {
            return Err(Error::conflict(
                "Podnest itself is restored on a new server, with podnest-admin restore-server.",
            ));
        }
        let gone = || {
            Error::conflict(
                "What this backup was made from is no longer there. Choose another database, app or \
                 project that gets the data.",
            )
        };
        let into = self.into.as_ref().or(backup.service_id.as_ref()).ok_or_else(gone)?;
        let subject =
            Subject::find(&**tx, into).await?.only(backup.part.clone()).map_err(|_| {
                Error::conflict(
                    "This is the backup of a database inside a Compose project. Choose a project.",
                )
            })?;
        // The data of one team never gets into another one.
        if target_of(&**tx, &backup).await?.team_id != subject.place.project.team_id {
            return Err(Error::not_found("backup"));
        }
        Ok((backup, subject))
    }

    /// What can be told before the backup was opened. engine tries it before it changes anything.
    async fn check_fits(
        &self,
        tx: &WriteTx,
        backup: &backups::Model,
        subject: &Subject,
    ) -> Result<()> {
        let Some(from) = backup.service_id.as_ref().filter(|_| self.moves(backup)) else {
            return Ok(());
        };
        let Some(from) = services::Entity::find_by_id(from).one(&**tx).await? else {
            return Ok(());
        };
        let engine = async |service: &services::Model| {
            let row = databases::Entity::find()
                .filter(databases::Column::ServiceId.eq(&service.id))
                .one(&**tx)
                .await?;
            Ok::<_, Error>(row.map(|row| row.engine))
        };
        let (from, into) = (engine(&from).await?, engine(&subject.service).await?);
        if from == into {
            return Ok(());
        }
        let name =
            |engine: Option<String>| engine.unwrap_or_else(|| "the files of volumes".to_owned());
        Err(Error::conflict(format!(
            "This backup holds {}, and {} needs {}.",
            name(from),
            subject.service.name,
            name(into)
        )))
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

    /// Whoever moves data chooses what the other service runs with, and can read the data there. So it
    /// takes someone who can change both, as for a copy.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let backup = find_backup(tx, &self.id).await?;
        if !self.moves(&backup) {
            return Ok(Vec::new());
        }
        let change = |files| if files { "services.update" } else { "databases.update" }.to_owned();
        let source = target_of(&**tx, &backup).await?;
        let from = match &backup.service_id {
            Some(id) => services::Entity::find_by_id(id).one(&**tx).await?,
            None => None,
        };
        let mut needs = vec![(Self::PERMISSION.to_owned(), source.clone())];
        match from {
            Some(from) => needs.push((change(from.kind != ServiceKind::Database), source)),
            // Nobody knows any more what it was.
            None => needs.extend([true, false].map(|files| (change(files), source.clone()))),
        }
        let subject = self.find(tx).await?.1;
        let files = subject.service.kind != ServiceKind::Database;
        needs.push((change(files), subject.target("service", &subject.service.id)));
        // Its programs would run these files beside folders of the server.
        needs.extend(needs_inside(&**tx, &subject.service).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (backup, subject) = self.find(tx).await?;
        if backup.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be restored."));
        }
        self.check_fits(tx, &backup, &subject).await?;
        subject.check_ready(&**tx).await?;
        let jobs = open_jobs(&**tx).await?;
        for job in jobs.iter().filter(|job| job["backup_id"] == *self.id) {
            if job["handler"] == RESTORE {
                return Err(Error::conflict("This backup is already being restored."));
            }
            if job["handler"] == REMOVE {
                return Err(Error::conflict("This backup is being deleted."));
            }
        }
        let name = &subject.name();
        let meanwhile = if subject.has_files() {
            "It is offline until its volumes are back."
        } else {
            "Apps that use it may fail for a moment."
        };
        let mut warnings = vec![if self.moves(&backup) {
            format!(
                "Everything in {name} is replaced with the data of this backup, which was made from \
                 something else. {meanwhile} Podnest first tries it in a separate container, and \
                 changes nothing if it does not fit."
            )
        } else if backup.reason == BackupReason::Upload {
            format!(
                "Everything in {name} is replaced with the data of a file that somebody sent. \
                 {meanwhile}"
            )
        } else {
            format!(
                "Everything that was saved in {name} after this backup is replaced. {meanwhile}"
            )
        }];
        warnings.push(if self.without_copy {
            "The data that is there now is NOT saved first, so this cannot be undone.".to_owned()
        } else {
            "The data that is there now is saved first and kept for 7 days.".to_owned()
        });
        if subject.part.is_some() {
            warnings.push(ACCOUNTS.to_owned());
        }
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
        let moves = self.moves(&backup);
        let service = &subject.service;
        subject.check_part(cx, tx).await?;
        let now = cx.clock.now_ms();
        let thing = Thing::Service(Box::new(subject.clone()));
        if !self.without_copy {
            let copy = NewBackup {
                service_id: service.id.clone(),
                part: backup.part.clone(),
                store_id: backup.store_id,
                plan_id: None,
                reason: BackupReason::BeforeRestore,
                expires_at: Some(now + KEEP_BEFORE_RESTORE_MS),
            };
            insert(tx, &self.before_id, copy, &thing).await?;
        }
        let before_id = (!self.without_copy).then_some(&self.before_id);
        let mut payload =
            json!({ "handler": RESTORE, "backup_id": self.id, "before_id": before_id });
        if let Some(part) = &backup.part {
            payload["part"] = json!(part);
        }
        if moves {
            payload["into"] = json!(service.id);
        }
        let job = NewJob {
            kind: JobKind::Restore,
            payload,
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
                expects: json!({ "service": subject.name() }),
            }
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
