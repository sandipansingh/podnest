//! Making a backup out of a file that a person has, such as one of `pg_dump`.
//!
//! The database itself is not touched. engine loads the file into an empty database of its own, in a
//! container without a network, and backs that up. The result is a normal backup, and restoring it
//! puts the data into the real database: with the question, the copy from before and the undo.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_stores, backups},
    kinds::{BackupReason, BackupState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{DAY_MS, NewBackup, Subject, Thing, insert, store_of_team};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// The handler of the job in `engine`. Its payload also holds the `trial`: the name of the container.
pub const FROM_FILE: &str = "backups.from_file";
/// Such a backup is in a folder of its own, which is the service's name with this at the end. Then
/// nobody who only sees the files takes it for data that was in the service.
pub const FROM_FILE_FOLDER: &str = ".files";
/// The start of the group of these jobs. The server follows.
pub const FILES_GROUP: &str = "files:";
/// The biggest file that is accepted, as it is sent.
pub const LARGEST_FILE: u64 = 5 * 1024 * 1024 * 1024;
/// Files of a team that `engine` did not read yet. Each one is on the disk until then.
const UNREAD_OF_A_TEAM: usize = 3;
/// How long the backup is kept. The person still has the file.
const KEEP_MS: i64 = 7 * DAY_MS;

/// The folder with the files that were sent. There is one folder in it for each service.
pub fn dumps(data_dir: &Path) -> PathBuf {
    data_dir.join("dumps")
}

/// Where `web` saves a file, and `engine` finds it.
pub fn dump_file(data_dir: &Path, service_id: &str, backup_id: &str) -> PathBuf {
    dumps(data_dir).join(service_id).join(format!("{backup_id}.dump"))
}

/// `web` saves the file in [`dump_file`] first, under the ID of the backup.
#[derive(Clone, Serialize, Deserialize)]
pub struct BackupFromFile {
    id: String,
    pub service_id: String,
    pub store_id: String,
    /// Of the file. For the record.
    pub size_bytes: u64,
    pub sha256: String,
}

impl BackupFromFile {
    pub fn new(service_id: impl Into<String>, store_id: impl Into<String>) -> Self {
        Self {
            id: new_id("bak"),
            service_id: service_id.into(),
            store_id: store_id.into(),
            size_bytes: 0,
            sha256: String::new(),
        }
    }

    /// The ID that the backup gets.
    pub fn id(&self) -> &str {
        &self.id
    }

    async fn subject(&self, tx: &WriteTx) -> Result<Subject> {
        let subject = Subject::find(&**tx, &self.service_id).await?;
        if subject.service.kind != ServiceKind::Database {
            return Err(Error::conflict("Only a database can read such a file."));
        }
        Ok(subject)
    }
}

register_action!(BackupFromFile);

#[async_trait]
impl Action for BackupFromFile {
    const NAME: &'static str = FROM_FILE;
    const PERMISSION: &'static str = "backups.create";
    /// A file can hold programs that the database runs.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.subject(tx).await?.target("backup", &self.id))
    }

    /// What is in the file runs with the rights of the database.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let subject = self.subject(tx).await?;
        Ok(vec![("databases.update".to_owned(), subject.target("service", &self.service_id))])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let subject = self.subject(tx).await?;
        let store = store_of_team(&**tx, &self.store_id, &subject.place.project.team_id).await?;
        // Each one takes the memory and the disk of a whole database. A backup has no team of its own,
        // but its store has one.
        let stores_of_team = backup_stores::Entity::find()
            .select_only()
            .column(backup_stores::Column::Id)
            .filter(backup_stores::Column::TeamId.eq(&subject.place.project.team_id));
        let unread: Vec<Option<String>> = backups::Entity::find()
            .select_only()
            .column(backups::Column::ServiceId)
            .filter(backups::Column::StoreId.in_subquery(stores_of_team.into_query()))
            .filter(backups::Column::Reason.eq(BackupReason::Upload))
            .filter(backups::Column::State.is_in([BackupState::Queued, BackupState::Running]))
            .into_tuple()
            .all(&**tx)
            .await?;
        if unread.iter().flatten().any(|id| *id == self.service_id) {
            return Err(Error::conflict(
                "Another file for this database is still being read. Wait until that is done.",
            ));
        }
        if unread.len() >= UNREAD_OF_A_TEAM {
            return Err(Error::conflict(
                "Your team has sent 3 files that are not read yet. Wait until one is done.",
            ));
        }
        let name = &subject.service.name;
        let warnings = vec![
            format!(
                "The data in {name} does not change yet. Podnest reads the file in a separate \
                 container first and makes a backup of it, which is kept for 7 days."
            ),
            format!("Restoring that backup then replaces everything in {name}."),
        ];
        let mut after = json!({ "of": name, "saved_in": store.name });
        if self.size_bytes > 0 {
            after["size_bytes"] = json!(self.size_bytes);
            after["sha256"] = json!(self.sha256);
        }
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let subject = self.subject(tx).await?;
        let now = cx.clock.now_ms();
        let new = NewBackup {
            service_id: self.service_id.clone(),
            part: None,
            store_id: self.store_id.clone(),
            plan_id: None,
            reason: BackupReason::Upload,
            expires_at: Some(now + KEEP_MS),
        };
        let server_id = subject.service.server_id.clone();
        insert(tx, &self.id, new, &Thing::Service(Box::new(subject))).await?;
        let job = NewJob {
            kind: JobKind::Backup,
            payload: json!({
                "handler": FROM_FILE, "backup_id": self.id, "trial": format!("{}-file", self.id),
            }),
            // One at a time on a server, so that files never take all places of the real backups.
            group_key: Some(format!("{FILES_GROUP}{server_id}")),
            server_id,
            run_at_ms: now,
        };
        queue::enqueue(tx, job).await?;
        let reason =
            "The database did not change. Delete the backup if you do not need it.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
