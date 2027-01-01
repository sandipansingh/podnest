//! Places that keep backups. The ids of the providers are the kinds in the `backup_stores` table.

use std::pin::Pin;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use tokio::io::AsyncRead;

automod::dir!("src/backup_stores");
crate::integration!(BackupStores, BackupStore);

pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;

/// Names are parts joined with `/`, such as `shop-db/2027-01-04.dump`. Call `check_name` first in
/// every method that takes one.
#[async_trait]
pub trait BackupStore: Send + Sync {
    /// Saves a file and returns its size in bytes, replacing an older one with the same name.
    ///
    /// A backup can be larger than the memory, so pass it on in pieces. If it is cut off halfway,
    /// nothing may show up under this name: a half backup must never look like a good one.
    async fn put(&self, name: &str, data: BoxRead) -> Result<u64>;

    /// If the file is gone, the error is `Error::NotFound`.
    async fn get(&self, name: &str) -> Result<BoxRead>;

    /// It is no error if the file is already gone.
    async fn remove(&self, name: &str) -> Result<()>;

    /// Every finished file, also when there are several pages of them.
    async fn list(&self) -> Result<Vec<StoredFile>>;

    /// How many bytes its disk can still take. Empty if nobody knows, as for storage elsewhere.
    async fn free_bytes(&self) -> Option<u64> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFile {
    pub name: String,
    pub size: u64,
    pub modified_ms: i64,
}

/// Refuses names that could reach outside the store.
pub(crate) fn check_name(name: &str) -> Result<()> {
    let good = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    if name.split('/').all(good) {
        Ok(())
    } else {
        Err(Error::invalid("name", "This backup name is not allowed."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_inside_the_store() {
        for good in ["a", "shop-db/2027-01-04T03_00.dump.enc"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", "/etc/passwd", "a//b", "a/", "../a", "a/../../b", ".", "a\\b", "a\0b"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
