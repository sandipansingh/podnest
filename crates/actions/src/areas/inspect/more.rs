//! New folders, other names and large files.

use super::*;

/// The handlers in `engine`.
pub const MAKE_FOLDER: &str = "files.make_folder";
pub const RENAME: &str = "files.rename";

/// What `engine` takes at once. It goes straight into the volume, so no part of Podnest holds it.
pub const LARGEST_UPLOAD: u64 = 1024 * 1024 * 1024;

/// What a change needs besides its own permission.
async fn needs(tx: &WriteTx, service_id: &str) -> Result<Vec<(String, Target)>> {
    let found = Found::find_active(&**tx, service_id).await?;
    Ok(compose::needs_inside(&**tx, &found.service).await?.into_iter().collect())
}

/// Makes an empty folder in a folder that is there.
#[derive(Serialize, Deserialize)]
pub struct MakeFolder {
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
}

register_action!(MakeFolder);

#[async_trait]
impl Action for MakeFolder {
    const NAME: &'static str = MAKE_FOLDER;
    const PERMISSION: &'static str = "volumes.update";
    const RISK: Risk = Risk::Risky;
    type Output = FileJob;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        Ok(Change { after: found.describe(&self.path), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(FileJob, Undo)> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        let payload = json!({
            "handler": MAKE_FOLDER,
            "service_id": self.service_id,
            "volume_id": self.volume_id,
            "path": self.path,
        });
        let reason = "The app may have put files into the folder. Delete it instead.".to_owned();
        Ok((found.job(tx, cx, payload).await?, Undo::Impossible { reason }))
    }
}

/// Gives a file or folder another name in the same folder.
#[derive(Serialize, Deserialize)]
pub struct RenameFile {
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
    /// Only the name, without a folder.
    pub name: String,
}

register_action!(RenameFile);

impl RenameFile {
    /// Where it is afterwards.
    fn new_path(&self) -> Result<FilePath> {
        let wrong = |message: &str| Err(Error::invalid("name", message));
        let (folder, name) = self.path.split();
        if self.name == name {
            return wrong("It already has this name.");
        }
        if self.name.contains('/') || FilePath::parse(&self.name).is_err() {
            return wrong("Write only a name, such as logo.png.");
        }
        let path =
            if folder.is_empty() { self.name.clone() } else { format!("{folder}/{}", self.name) };
        FilePath::parse(&path)
    }
}

#[async_trait]
impl Action for RenameFile {
    const NAME: &'static str = RENAME;
    const PERMISSION: &'static str = "volumes.update";
    /// The app may look for the old name.
    const RISK: Risk = Risk::Risky;
    type Output = FileJob;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        let (before, after) = (found.describe(&self.path), found.describe(&self.new_path()?));
        Ok(Change { before, after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(FileJob, Undo)> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        let path = self.new_path()?;
        let payload = json!({
            "handler": RENAME,
            "service_id": self.service_id,
            "volume_id": self.volume_id,
            "path": self.path,
            "name": self.name,
        });
        let expects = found.describe(&path);
        let args = json!(Self {
            service_id: self.service_id.clone(),
            volume_id: self.volume_id.clone(),
            path,
            name: self.path.split().1.to_owned(),
        });
        let undo = Undo::Run { action: Self::NAME, args, expects };
        Ok((found.job(tx, cx, payload).await?, undo))
    }
}

/// Writes down that somebody sends a file, just before `web` passes it on to `engine`.
#[derive(Clone, Serialize, Deserialize)]
pub struct UploadFile {
    pub service_id: String,
    pub volume_id: String,
    pub path: FilePath,
    pub size_bytes: u64,
}

register_action!(UploadFile);

#[async_trait]
impl Action for UploadFile {
    const NAME: &'static str = "files.upload";
    const PERMISSION: &'static str = "volumes.update";
    /// Apps run files from their volumes, and the old content is gone.
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = FoundVolume::find(&**tx, &self.service_id, &self.volume_id).await?;
        found.check()?;
        if self.size_bytes > LARGEST_UPLOAD {
            return Err(Error::invalid("file", "The file is too large. It may have up to 1 GB."));
        }
        let mut after = found.describe(&self.path);
        after["size_bytes"] = json!(self.size_bytes);
        let warnings = vec!["If the file exists, its old content is lost.".to_owned()];
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "Podnest keeps no copy of the old file. Use a backup.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}
