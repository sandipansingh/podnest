//! Files in the volumes of apps, and terminals in their containers.
//!
//! An AI needs approval for a change to a file. It cannot open a terminal or read a file at all,
//! because nobody could approve that before it happened.

mod more;
pub mod on_server;
mod path;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result, Secret, SecretBox, new_id};
use podnest_db::{
    WriteTx,
    entities::volumes,
    kinds::{ServiceKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{compose, services::Found},
    register_action,
};

pub use more::{LARGEST_UPLOAD, MAKE_FOLDER, MakeFolder, RENAME, RenameFile, UploadFile};
pub use path::FilePath;

/// The handlers in `engine`.
pub const WRITE: &str = "files.write";
pub const DELETE: &str = "files.delete";

/// It is held in memory and in the database until it is written.
pub const LARGEST_FILE: usize = 5 * 1024 * 1024;

/// What a file change gives back.
#[derive(Debug, Serialize)]
pub struct FileJob {
    /// The volume.
    pub id: String,
    /// `engine` makes the change. The job says whether it worked.
    pub job_id: String,
}

/// A volume whose files people may see, with the service it belongs to.
#[derive(Clone, Debug)]
pub struct FoundVolume {
    pub volume: volumes::Model,
    pub service: Found,
}

impl FoundVolume {
    /// Only a volume of this service, and only one with files that make sense to people.
    pub async fn find(db: &impl ConnectionTrait, service_id: &str, id: &str) -> Result<Self> {
        let service = Found::find_active(db, service_id).await?;
        let volume = volumes::Entity::find_by_id(id)
            .filter(volumes::Column::ServiceId.eq(service_id))
            .filter(volumes::Column::DeletedAt.is_null())
            .one(db)
            .await?;
        let volume = volume.ok_or_else(|| Error::not_found("volume"))?;
        Ok(Self { volume, service })
    }

    /// Call it after the permission was checked.
    pub fn check(&self) -> Result<()> {
        if self.service.service.kind == ServiceKind::Database {
            return Err(Error::conflict(
                "The files of a database cannot be opened, because one change can destroy it. Use \
                 a backup or a connection to it instead.",
            ));
        }
        if self.volume.kind == VolumeKind::File {
            return Err(Error::conflict(
                "This is a config file. It is read and changed under Volumes.",
            ));
        }
        if self.volume.kind != VolumeKind::Volume {
            return Err(Error::conflict(
                "This is a folder of the server itself, so its files cannot be opened here.",
            ));
        }
        Ok(())
    }

    pub fn target(&self) -> Target {
        self.service.place.target("volume", &self.volume.id)
    }

    fn describe(&self, path: &FilePath) -> serde_json::Value {
        json!({
            "service": self.service.service.name,
            "volume": self.volume.name,
            "path": path.as_str(),
        })
    }

    async fn job(&self, tx: &WriteTx, cx: &Cx, payload: serde_json::Value) -> Result<FileJob> {
        let job = NewJob {
            kind: JobKind::Check,
            payload,
            server_id: self.service.service.server_id.clone(),
            // Two changes to one file must not overtake each other.
            group_key: Some(format!("files:{}", self.volume.id)),
            run_at_ms: cx.clock.now_ms(),
        };
        Ok(FileJob { id: self.volume.id.clone(), job_id: queue::enqueue(tx, job).await? })
    }
}

fn sealed_for(write_id: &str) -> String {
    format!("jobs.file:{write_id}")
}

/// What a job of `WriteFile` brings to the file.
pub fn open_content(secrets: &SecretBox, write_id: &str, sealed: &str) -> Result<Vec<u8>> {
    secrets.open(sealed, &sealed_for(write_id))
}

/// Makes a file, or replaces it.
#[derive(Serialize, Deserialize)]
pub struct WriteFile {
    write_id: String,
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
    /// In base64. Files often hold passwords.
    #[serde(with = "podnest_core::secret::for_sealing")]
    content: Secret,
}

register_action!(WriteFile);

impl WriteFile {
    pub fn new(service_id: String, volume_id: String, path: FilePath, content: Secret) -> Self {
        Self { write_id: new_id("write"), service_id, volume_id, path, content }
    }

    fn content(&self) -> Result<Vec<u8>> {
        let content = BASE64_STANDARD.decode(self.content.expose()).map_err(|_| {
            Error::invalid("content_base64", "The content must be written in base64.")
        })?;
        if content.len() > LARGEST_FILE {
            let message = "The file is too large. At most 5 MB can be saved here.";
            return Err(Error::invalid("content_base64", message));
        }
        Ok(content)
    }
}

#[async_trait]
impl Action for WriteFile {
    const NAME: &'static str = WRITE;
    const PERMISSION: &'static str = "volumes.update";
    /// Apps run files from their volumes, and the old content is gone.
    const RISK: Risk = Risk::Risky;
    type Output = FileJob;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok(compose::needs_inside(&**tx, &found.service).await?.into_iter().collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        let mut after = found.describe(&self.path);
        after["size_bytes"] = json!(self.content()?.len());
        let warnings = vec!["If the file exists, its old content is lost.".to_owned()];
        Ok(Change { after, warnings, ..Default::default() })
    }

    /// Whoever approves a plan can see what an AI wants to write.
    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        let content = self.content().unwrap_or_default();
        let text = String::from_utf8(content)
            .unwrap_or_else(|_| format!("Not a text. In base64: {}", self.content.expose()));
        vec![("content", text.into())]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(FileJob, Undo)> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        let sealed = cx.secrets.seal(&self.content()?, &sealed_for(&self.write_id))?;
        let payload = json!({
            "handler": WRITE,
            "service_id": self.service_id,
            "volume_id": self.volume_id,
            "path": self.path,
            "write_id": self.write_id,
            "content_sealed": sealed,
        });
        let reason = "Podnest keeps no copy of the old file. Use a backup.".to_owned();
        Ok((found.job(tx, cx, payload).await?, Undo::Impossible { reason }))
    }
}

/// Deletes a file, or a folder with everything in it.
#[derive(Serialize, Deserialize)]
pub struct DeleteFile {
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
}

register_action!(DeleteFile);

#[async_trait]
impl Action for DeleteFile {
    const NAME: &'static str = DELETE;
    const PERMISSION: &'static str = "volumes.delete";
    const RISK: Risk = Risk::Risky;
    type Output = FileJob;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok(compose::needs_inside(&**tx, &found.service).await?.into_iter().collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        let warnings =
            vec!["This cannot be undone. A folder is deleted with everything in it.".to_owned()];
        Ok(Change { before: found.describe(&self.path), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(FileJob, Undo)> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        let payload = json!({
            "handler": DELETE,
            "service_id": self.service_id,
            "volume_id": self.volume_id,
            "path": self.path,
        });
        let reason = "Podnest keeps no copy of deleted files. Use a backup.".to_owned();
        Ok((found.job(tx, cx, payload).await?, Undo::Impossible { reason }))
    }
}

/// Writes down that somebody read the content of a file. It changes nothing.
#[derive(Serialize, Deserialize)]
pub struct ReadFile {
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
}

register_action!(ReadFile);

#[async_trait]
impl Action for ReadFile {
    const NAME: &'static str = "files.read";
    /// Not `volumes.read`, which every member has: files often hold passwords.
    const PERMISSION: &'static str = "volumes.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        Ok(Change { after: found.describe(&self.path), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "Reading a file changes nothing.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}

/// Writes down that somebody opened a terminal. What happens in it is not recorded.
#[derive(Serialize, Deserialize)]
pub struct OpenTerminal {
    pub service_id: String,
    /// The name of the container.
    pub container: String,
}

register_action!(OpenTerminal);

impl OpenTerminal {
    /// Everything that is needed for this service. The data of a database is behind its terminal,
    /// and so are the folders of the server that a Compose project has.
    pub async fn all_needs(
        db: &impl ConnectionTrait,
        found: &Found,
    ) -> Result<Vec<(String, Target)>> {
        let mut needs = vec![(Self::PERMISSION.to_owned(), found.target())];
        if found.service.kind == ServiceKind::Database {
            needs.push(("databases.update".to_owned(), found.target()));
        }
        needs.extend(compose::needs_inside(db, &found.service).await?);
        Ok(needs)
    }
}

#[async_trait]
impl Action for OpenTerminal {
    const NAME: &'static str = "services.terminal";
    const PERMISSION: &'static str = "services.terminal";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Self::all_needs(&**tx, &found).await
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change { after: json!({ "container": self.container }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "What was done in a terminal is not recorded.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}
