//! A folder on the server itself. It does not help if the whole server is lost.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use async_trait::async_trait;
use podnest_core::{Error, Result};
use tokio::{
    fs::{self, File},
    io,
};

use super::{BackupStore, BoxRead, StoredFile, check_name};
use crate::{Field, Label, Provider, Settings};

inventory::submit! {
    Provider::<dyn BackupStore> {
        id: "local",
        name: "Folder on this server",
        label: Label::Stable,
        fields: &[Field::text(
            "folder",
            "Folder",
            "If empty, it is /var/lib/podnest/backups. Podnest runs in a container, so it cannot \
             see other folders of the server unless you add them to it. If the server is lost, \
             these backups are lost with it.",
        )
        .optional()],
        open: |settings| Ok(Box::new(Local::new(settings)?)),
    }
}

/// The installer makes it, and gives it to the container of `engine`.
const FOLDER: &str = "/var/lib/podnest/backups";
/// A file has this ending until it is complete.
const PART: &str = ".part";

struct Local {
    folder: PathBuf,
}

impl Local {
    fn new(settings: Settings) -> Result<Self> {
        let folder =
            PathBuf::from(settings.get("folder").map_or(FOLDER, |folder| folder.expose().trim()));
        if !folder.is_absolute() {
            return Err(Error::invalid("folder", "The folder must start with /."));
        }
        Ok(Self { folder })
    }

    /// The folder is never made here. If its disk is not mounted, backups would land elsewhere.
    async fn check_folder(&self) -> Result<()> {
        match fs::metadata(&self.folder).await {
            Ok(found) if found.is_dir() => Ok(()),
            _ => Err(Error::invalid(
                "folder",
                format!(
                    "Podnest does not see the folder {}. After the normal install, only {FOLDER} \
                     is there.",
                    self.folder.display()
                ),
            )),
        }
    }

    /// Where the file goes, and where it is until it is complete.
    fn paths(&self, name: &str) -> Result<(PathBuf, PathBuf)> {
        check_name(name)?;
        if name.ends_with(PART) {
            return Err(Error::invalid("name", "This backup name is not allowed."));
        }
        Ok((self.folder.join(name), self.folder.join(format!("{name}{PART}"))))
    }
}

async fn write(path: &Path, mut data: BoxRead) -> io::Result<u64> {
    let mut file = File::create(path).await?;
    let size = io::copy(&mut data, &mut file).await?;
    file.sync_all().await?;
    Ok(size)
}

async fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path).await {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[async_trait]
impl BackupStore for Local {
    async fn put(&self, name: &str, data: BoxRead) -> Result<u64> {
        let (path, part) = self.paths(name)?;
        self.check_folder().await?;
        let folder = path.parent().unwrap_or(&self.folder);
        fs::create_dir_all(folder).await?;
        let written = async {
            let size = write(&part, data).await?;
            fs::rename(&part, &path).await?;
            // Without this, a power cut could undo the new name.
            File::open(folder).await?.sync_all().await?;
            Ok(size)
        };
        let result: io::Result<u64> = written.await;
        if result.is_err() {
            remove_if_there(&part).await.ok();
        }
        Ok(result?)
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        match File::open(self.paths(name)?.0).await {
            Ok(file) => Ok(Box::pin(file)),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(Error::not_found("backup")),
            Err(error) => Err(error.into()),
        }
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let (path, part) = self.paths(name)?;
        remove_if_there(&path).await?;
        Ok(remove_if_there(&part).await?)
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        self.check_folder().await?;
        let mut files = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let mut entries = fs::read_dir(self.folder.join(&folder)).await?;
            while let Some(entry) = entries.next_entry().await? {
                // Files that Podnest did not put there can have any name, and are left out.
                let Ok(name) = entry.file_name().into_string() else { continue };
                let name = format!("{folder}{name}");
                if check_name(&name).is_err() || name.ends_with(PART) {
                    continue;
                }
                let about = entry.metadata().await?;
                if about.is_dir() {
                    folders.push(format!("{name}/"));
                } else if about.is_file() {
                    let modified = about.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default();
                    let modified_ms = modified.as_millis() as i64;
                    files.push(StoredFile { name, size: about.len(), modified_ms });
                }
            }
        }
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use podnest_core::Secret;
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::open;

    fn local(folder: &Path) -> Box<dyn BackupStore> {
        let folder = Secret::from(folder.to_str().unwrap());
        open("local", Settings::from([("folder".into(), folder)])).unwrap()
    }

    async fn read(store: &dyn BackupStore, name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    fn data(bytes: &'static [u8]) -> BoxRead {
        Box::pin(bytes)
    }

    #[tokio::test]
    async fn local_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = local(dir.path());
        assert_eq!(store.put("shop-db/1.dump", data(b"old")).await.unwrap(), 3);
        assert_eq!(store.put("shop-db/1.dump", data(b"newer")).await.unwrap(), 5);
        store.put("2.dump", data(b"")).await.unwrap();
        assert_eq!(read(&*store, "shop-db/1.dump").await, b"newer");

        let mut files = store.list().await.unwrap();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.size)).collect();
        assert_eq!(found, [("2.dump", 0), ("shop-db/1.dump", 5)]);
        assert!(files[0].modified_ms > 1_767_225_600_000);

        store.remove("shop-db/1.dump").await.unwrap();
        store.remove("shop-db/1.dump").await.unwrap();
        assert_eq!(store.get("shop-db/1.dump").await.err().unwrap().code(), "not_found");
    }

    #[tokio::test]
    async fn a_backup_that_was_cut_off_is_never_offered() {
        let dir = tempfile::tempdir().unwrap();
        let store = local(dir.path());
        let broken = cut_off();
        assert!(store.put("1.dump", broken).await.is_err());
        assert!(store.list().await.unwrap().is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "it was cleaned up");

        // What a power cut leaves behind.
        std::fs::write(dir.path().join("2.dump.part"), "half").unwrap();
        assert!(store.list().await.unwrap().is_empty());
        store.remove("2.dump").await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// Gives a few bytes and then fails.
    fn cut_off() -> BoxRead {
        struct Broken;
        impl tokio::io::AsyncRead for Broken {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Ready(Err(io::Error::other("cut off")))
            }
        }
        Box::pin((&b"half"[..]).chain(Broken))
    }

    #[tokio::test]
    async fn names_cannot_leave_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = local(dir.path());
        assert!(store.put("../x", data(b"x")).await.is_err());
        assert!(store.get("../x").await.is_err());
        assert!(store.remove("/etc/hostname").await.is_err());
        assert!(store.put("x.part", data(b"x")).await.is_err());
    }

    #[tokio::test]
    async fn local_explains_a_missing_folder() {
        // A disk that is not mounted must not look like a store without backups.
        let dir = tempfile::tempdir().unwrap();
        let store = local(&dir.path().join("gone"));
        for error in
            [store.put("1.dump", data(b"x")).await.unwrap_err(), store.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "folder"), "{error}");
        }
        assert!(!dir.path().join("gone").exists());
        let relative = Settings::from([("folder".into(), Secret::from("backups"))]);
        assert!(open::<dyn BackupStore>("local", relative).is_err());
    }
}
