//! A place elsewhere is often slower than the disk of this server. So an encrypted copy waits here for
//! its way there, and the app runs again once the copy is made.
//!
//! The file has no name. So it is gone when nobody holds it any more, also after a crash.

use std::{fs::File, io, path::Path};

use rustix::{
    fs::{FallocateFlags, fallocate, statvfs},
    io::Errno,
};
use tokio::io::{AsyncSeekExt, AsyncWriteExt, BufReader, copy_buf};

use super::BoxRead;
use crate::host::RESERVED_BYTES;

/// What is written at once.
const PIECE: usize = 1024 * 1024;

pub(super) struct Aside(File);

impl Aside {
    /// Nothing if the disk does not clearly have room for files of this size.
    pub fn new(folder: &Path, bytes: u64) -> Option<Self> {
        match Self::try_new(folder, bytes) {
            Ok(aside) => aside,
            Err(error) => {
                tracing::warn!("a backup cannot wait on this server: {error}");
                None
            }
        }
    }

    fn try_new(folder: &Path, bytes: u64) -> io::Result<Option<Self>> {
        // An archive also names its files, and each of many small ones needs more than it holds.
        let bytes = bytes.saturating_add(bytes / 4).saturating_add(RESERVED_BYTES / 8);
        let disk = statvfs(folder)?;
        let free = disk.f_bavail.saturating_mul(disk.f_frsize);
        if bytes.saturating_add(RESERVED_BYTES.saturating_mul(2)) > free {
            return Ok(None);
        }
        let file = tempfile::tempfile_in(folder)?;
        // Taken at once, so that two backups never count on the same room.
        match fallocate(&file, FallocateFlags::KEEP_SIZE, 0, bytes) {
            // Some disks cannot do that.
            Ok(()) | Err(Errno::OPNOTSUPP) => Ok(Some(Self(file))),
            Err(Errno::NOSPC | Errno::DQUOT | Errno::FBIG) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes all of it, and returns it again from the start.
    pub async fn keep(self, data: BoxRead) -> io::Result<BoxRead> {
        let mut file = tokio::fs::File::from_std(self.0);
        let size = copy_buf(&mut BufReader::with_capacity(PIECE, data), &mut file).await?;
        file.flush().await?;
        // What was taken and is not needed.
        file.set_len(size).await?;
        file.rewind().await?;
        Ok(Box::pin(file))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use tokio::io::AsyncReadExt;

    use super::*;

    #[tokio::test]
    async fn a_copy_waits_without_a_name_and_takes_only_what_it_needs() {
        let folder = tempfile::tempdir().unwrap();
        let aside = Aside::new(folder.path(), 100 << 20).unwrap();
        let same = aside.0.try_clone().unwrap();
        assert!(same.metadata().unwrap().blocks() * 512 >= 100 << 20, "the room is taken");
        let data = b"copy ".repeat(700_000);
        let mut kept = aside.keep(Box::pin(io::Cursor::new(data.clone()))).await.unwrap();
        assert!(same.metadata().unwrap().blocks() * 512 < 10 << 20);
        let mut read = Vec::new();
        kept.read_to_end(&mut read).await.unwrap();
        assert!(read == data);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_disk_without_clear_room_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        assert!(Aside::new(folder.path(), 1 << 50).is_none());
        assert!(Aside::new(folder.path(), u64::MAX).is_none());
        assert!(Aside::new(&folder.path().join("gone"), 1).is_none());
    }
}
