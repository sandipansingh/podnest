//! Reading the data of a backup, to save it on a computer.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{backups, databases as rows, services},
    kinds::{BackupState, ServiceKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{find_backup, is_own, target_of};
use crate::{Action, Change, Cx, Risk, Target, Undo, areas::databases::engine, register_action};

/// The header in which `engine` says what the name of a file ends with, if only the backup itself
/// tells: one database inside a project is one file, and several are an archive.
pub const FILE_ENDING: &str = "x-podnest-file-ending";

/// Writes down that somebody downloaded a backup. It changes nothing.
///
/// An AI must never get the data. Nobody can approve a download before it happens, so the route
/// refuses it.
#[derive(Clone, Serialize, Deserialize)]
pub struct DownloadBackup {
    pub id: String,
}

register_action!(DownloadBackup);

#[async_trait]
impl Action for DownloadBackup {
    const NAME: &'static str = "backups.download";
    /// Not `backups.read`, which every member has: that shows only when backups were made.
    const PERMISSION: &'static str = "backups.restore";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(&**tx, &find_backup(tx, &self.id).await?).await
    }

    /// Whoever has the file has all the data in it. So it takes someone who can get at it anyway:
    /// at the password of the database, or at the files of the volumes.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let backup = find_backup(tx, &self.id).await?;
        let target = target_of(&**tx, &backup).await?;
        let rights: &[&str] = match service_of(&**tx, &backup).await?.map(|service| service.kind) {
            Some(ServiceKind::Database) => &["databases.update"],
            Some(_) => &["volumes.update"],
            // Nobody knows any more what it was.
            None => &["databases.update", "volumes.update"],
        };
        Ok(rights.iter().map(|&right| (right.to_owned(), target.clone())).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let backup = find_backup(tx, &self.id).await?;
        if is_own(&backup) {
            return Err(Error::conflict(
                "This backup holds the data of all teams, so it cannot be downloaded. Restore it on \
                 a new server with podnest-admin restore-server.",
            ));
        }
        if backup.state != BackupState::Done {
            return Err(Error::conflict(
                "This backup is not complete, so it cannot be downloaded.",
            ));
        }
        let after = json!({ "file": file_name(&**tx, &backup).await? });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "A file that was downloaded cannot be taken back.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}

async fn service_of(
    db: &impl ConnectionTrait,
    backup: &backups::Model,
) -> Result<Option<services::Model>> {
    Ok(match &backup.service_id {
        Some(id) => services::Entity::find_by_id(id).one(db).await?,
        None => None,
    })
}

/// Of a file whose kind nobody knows.
const ANY_ENDING: &str = "backup";

/// The same with what `engine` said about the file, if it said something.
pub fn with_ending(name: &str, ending: Option<&str>) -> String {
    let safe = |ending: &&str| ending.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
    match (name.strip_suffix(ANY_ENDING), ending.filter(safe)) {
        (Some(start), Some(ending)) => format!("{start}{ending}"),
        _ => name.to_owned(),
    }
}

/// How the file is called on a person's computer, such as `shop-db-2027-01-01T03-00Z.dump`.
pub async fn file_name(db: &impl ConnectionTrait, backup: &backups::Model) -> Result<String> {
    // `shop-db/2027-01-01T03-00Z-bak_….backup`
    let location = backup.location.as_deref().unwrap_or_default();
    let (folder, file) = location.split_once('/').unwrap_or(("backup", location));
    let folder = folder.split('.').next().unwrap_or_default();
    let made = file.split("-bak_").next().unwrap_or_default().trim_end_matches(".backup");
    let ending = match service_of(db, backup).await? {
        _ if backup.part.is_some() => None,
        Some(service) if service.kind == ServiceKind::Database => {
            let row = rows::Entity::find().filter(rows::Column::ServiceId.eq(&service.id));
            row.one(db).await?.and_then(|row| Some(engine(&row.engine).ok()?.dump_ending()))
        }
        Some(_) => Some("tar"),
        None => None,
    };
    let part = backup.part.as_ref().map(|part| format!("-{part}")).unwrap_or_default();
    let name = format!("{folder}{part}-{made}.{}", ending.unwrap_or(ANY_ENDING));
    // It goes into a header.
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    Ok(name.chars().map(|c| if safe(c) { c } else { '-' }).collect())
}
