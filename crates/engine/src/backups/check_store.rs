//! Tries a place for backups the way a backup uses it.

use std::{io::Cursor, time::Duration};

use podnest_actions::areas::backups::CHECK_STORE;
use podnest_core::{Error, Result, new_id};
use podnest_db::queue::JobKind;
use tokio::{io::AsyncReadExt, time::timeout};

use super::Backups;
use crate::work::Handler;

const LONGEST: Duration = Duration::from_secs(60);
const TEXT: &[u8] = b"Podnest checks this place. This file can be deleted.\n";

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: CHECK_STORE,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["store_id"].as_str().unwrap_or_default();
            Backups::new(&engine).check_store(id).await
        }),
    }
}

impl Backups<'_> {
    pub async fn check_store(&self, store_id: &str) -> Result<()> {
        let store = self.store(store_id).await?;
        // Not the name of any backup, so nothing ever takes it for one.
        let name = format!("podnest.check/{}.txt", new_id("chk"));
        let work = async {
            store.put(&name, Box::pin(Cursor::new(TEXT))).await?;
            let read = async {
                let mut text = Vec::new();
                let file = store.get(&name).await?;
                file.take(TEXT.len() as u64 + 1).read_to_end(&mut text).await.map_err(|error| {
                    Error::conflict(format!("A file there could not be read again: {error}"))
                })?;
                Ok(text)
            };
            let read: Result<_> = read.await;
            // Old backups must go away by themselves, so that has to work too.
            let removed = store.remove(&name).await;
            if read? != TEXT {
                return Err(Error::conflict("A file there came back with other content."));
            }
            removed
        };
        let slow = |_| Error::conflict("This place did not answer within a minute.");
        timeout(LONGEST, work).await.map_err(slow)?
    }
}
