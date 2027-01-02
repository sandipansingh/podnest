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
use crate::{
    host::{DiskSpace, RESERVED_BYTES},
    monitoring::{ROOM_PERCENT, used_percent},
};

/// What is written at once.
const PIECE: usize = 1024 * 1024;
/// So far below the limit for making room, because other things fill the disk in the meantime.
const DISTANCE: u64 = 5;

pub(super) struct Aside(File);

/// How full the disk may get with a copy, if Podnest makes room from `percent` on. A copy must never
/// make it delete old versions of apps, or warn about a full disk.
pub(super) fn below(percent: u8) -> u64 {
    u64::from(percent).saturating_sub(DISTANCE).min(ROOM_PERCENT)
}

fn fits(disk: &DiskSpace, bytes: u64, below: u64) -> bool {
    let Some(left) = disk.free_bytes.checked_sub(bytes) else { return false };
    let with_it = DiskSpace { total_bytes: disk.total_bytes, free_bytes: left };
    left >= RESERVED_BYTES * 2 && used_percent(&with_it) < below
}

impl Aside {
    /// Nothing if the disk would not stay less full than `below` percent with files of this size.
    pub fn new(folder: &Path, bytes: u64, below: u64) -> Option<Self> {
        match Self::try_new(folder, bytes, below) {
            Ok(aside) => aside,
            Err(error) => {
                tracing::warn!("a backup cannot wait on this server: {error}");
                None
            }
        }
    }

    fn try_new(folder: &Path, bytes: u64, below: u64) -> io::Result<Option<Self>> {
        // An archive also names its files, and each of many small ones needs more than it holds.
        let bytes = bytes.saturating_add(bytes / 4).saturating_add(RESERVED_BYTES / 8);
        let disk = statvfs(folder)?;
        let disk = DiskSpace {
            total_bytes: disk.f_blocks.saturating_mul(disk.f_frsize),
            free_bytes: disk.f_bavail.saturating_mul(disk.f_frsize),
        };
        if !fits(&disk, bytes, below) {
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
        let aside = Aside::new(folder.path(), 100 << 20, 101).unwrap();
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
        assert!(Aside::new(folder.path(), 1 << 50, 101).is_none());
        assert!(Aside::new(folder.path(), u64::MAX, 101).is_none());
        assert!(Aside::new(&folder.path().join("gone"), 1, 101).is_none());
        assert!(Aside::new(folder.path(), 1, 0).is_none());
    }

    #[test]
    fn a_copy_never_makes_podnest_clean_the_disk_or_warn_about_it() {
        const GB: u64 = 1 << 30;
        let disk = |free| DiskSpace { total_bytes: 100 * GB, free_bytes: free * GB };
        assert_eq!((below(85), below(95), below(50)), (75, 75, 45));
        // 65% full, and 90% with the copy.
        assert!(!fits(&disk(35), 25 * GB, below(85)));
        assert!(!fits(&disk(35), 10 * GB, below(85)));
        assert!(fits(&disk(35), 9 * GB, below(85)));
        // Somebody wants more room.
        assert!(!fits(&disk(55), 9 * GB, below(50)) && fits(&disk(70), 9 * GB, below(50)));
        // A small disk also keeps what builds need.
        let small = DiskSpace { total_bytes: 10 * GB, free_bytes: 5 * GB };
        assert!(!fits(&small, 2 * GB, 101) && fits(&small, GB, 101));
    }
}
