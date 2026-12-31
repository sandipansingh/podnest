use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
};

use bytes::Bytes;
use futures_util::TryStreamExt;
use podnest_actions::{
    LOCAL_SERVER,
    areas::backups::{self as area, OWN_FOLDER},
};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{backup_stores, backups},
    kinds::{BackupState, StoreKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};
use sha2::{Digest, Sha256};
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use super::{Backups, BoxRead, Source, own, seal};
use crate::host::Host;

/// What was learned while a file went by.
#[derive(Default)]
struct Seen {
    digest: Sha256,
    /// Why reading it failed.
    error: Option<String>,
}

/// Lets the data pass and looks at it.
fn watch(data: BoxRead, seen: Arc<Mutex<Seen>>) -> BoxRead {
    let (sum, failed) = (seen.clone(), seen);
    let lock = |seen: &Mutex<Seen>, note: &dyn Fn(&mut Seen)| {
        note(&mut seen.lock().unwrap_or_else(PoisonError::into_inner));
    };
    let data = ReaderStream::with_capacity(data, 64 * 1024)
        .inspect_ok(move |bytes: &Bytes| lock(&sum, &|seen| seen.digest.update(bytes)))
        .inspect_err(move |error: &io::Error| {
            lock(&failed, &|seen| seen.error = Some(error.to_string()));
        });
    Box::pin(StreamReader::new(data))
}

/// Backups on the server itself must not fill its last space.
pub(super) async fn check_room(host: &dyn Host) -> Result<()> {
    if host.disk().await?.is_full() {
        return Err(Error::conflict(
            "The server's disk is almost full. Free some space and try again.",
        ));
    }
    Ok(())
}

impl Backups<'_> {
    /// Makes a backup whose row is already saved. It can be called again after it was interrupted.
    /// If it fails, the row says so, and nothing is left in the store.
    pub async fn make(&self, backup_id: &str, stop: &CancellationToken) -> Result<()> {
        let row = self.find(backup_id).await?;
        if row.state == BackupState::Done {
            return Ok(());
        }
        let work = async {
            let made = self.try_make(&row).await;
            let made = match made {
                Ok((size, checksum)) => {
                    self.end(&row.id, BackupState::Done, Some((size, checksum))).await
                }
                Err(error) => {
                    self.end(&row.id, BackupState::Failed, None).await?;
                    Err(error)
                }
            };
            let failed = made.as_ref().err().map(Error::public_message);
            if let Err(error) = self.tell(&row, failed.as_deref()).await {
                tracing::warn!("nobody was told how the backup {} ended: {error}", row.id);
            }
            if let Err(error) = self.tidy().await {
                tracing::warn!("old backups could not be tidied: {error}");
            }
            made
        };
        tokio::select! {
            made = work => made,
            // The row is left alone. `tidy` ends it, unless somebody else works on it.
            () = stop.cancelled() => Err(Error::conflict("The backup was stopped.")),
        }
    }

    async fn try_make(&self, row: &backups::Model) -> Result<(u64, String)> {
        // Empty for Podnest itself.
        let source = match &row.service_id {
            Some(id) => Some(self.source(id).await?),
            None if area::is_own(row) => None,
            None => return Err(Error::not_found("database")),
        };
        let db = self.engine.cx.db.read();
        let place = backup_stores::Entity::find_by_id(&row.store_id).one(db).await?;
        if source.is_none() || place.is_some_and(|place| place.kind == StoreKind::Local) {
            let host = match &source {
                Some(source) => source.host.clone(),
                None => self.engine.host(LOCAL_SERVER).await?,
            };
            check_room(&*host).await?;
        }
        let store = self.store(&row.store_id).await?;
        let folder = source.as_ref().map_or(OWN_FOLDER, |source| &source.database.spec.name);
        let name = format!("{folder}/{}.backup", file_name(&row.id));
        self.start(&row.id, &name).await?;
        // What an interrupted try may have left behind. Some stores keep half a file out of sight.
        store.remove(&name).await.ok();

        let data: BoxRead = match &source {
            Some(source) => source.dump().await?,
            None => {
                let copy = own::copy(&self.engine.cx.db, &self.engine.config.data_dir).await?;
                Box::pin(tokio::fs::File::from_std(copy))
            }
        };
        let (read, stored) = (Arc::default(), Arc::<Mutex<Seen>>::default());
        let sealed = seal::seal(&self.engine.cx.secrets, &row.id, watch(data, Arc::clone(&read)))?;
        let saved = store.put(&name, watch(sealed, stored.clone())).await;

        let failed = read.lock().unwrap_or_else(PoisonError::into_inner).error.take();
        if saved.is_err() || failed.is_some() {
            store.remove(&name).await.ok();
        }
        // The store only knows that its input broke off. The reason is with the database.
        if let Some(reason) = failed {
            let reason = source.map_or(reason.clone(), |source| source.clean(&reason));
            return Err(Error::conflict(format!("The database could not be copied: {reason}")));
        }
        let size = saved?;
        let digest = stored.lock().unwrap_or_else(PoisonError::into_inner).digest.clone();
        let checksum = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        Ok((size, checksum))
    }

    async fn start(&self, id: &str, name: &str) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        let row = backups::ActiveModel {
            id: Set(id.to_owned()),
            state: Set(BackupState::Running),
            location: Set(Some(name.to_owned())),
            ..Default::default()
        };
        row.update(&*tx).await?;
        tx.commit().await
    }

    async fn end(&self, id: &str, state: BackupState, file: Option<(u64, String)>) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        let row = backups::Entity::find_by_id(id).one(&*tx).await?;
        let mut row = row.ok_or_else(|| Error::not_found("backup"))?.into_active_model();
        row.state = Set(state);
        if let Some((size, checksum)) = file {
            row.size_bytes = Set(Some(size.try_into().unwrap_or(i64::MAX)));
            row.checksum = Set(Some(checksum));
        }
        row.update(&*tx).await?;
        tx.commit().await
    }
}

impl Source {
    /// A full copy of the data. It must be read to the end.
    pub async fn dump(&self) -> Result<BoxRead> {
        let command = self.database.engine.dump(&self.database.spec);
        self.host.exec_stream_with(&self.database.spec.name, &command, None).await
    }
}

/// Starts with the time, so that people find the right file in their store.
fn file_name(backup_id: &str) -> String {
    let at = created_at_ms(backup_id).unwrap_or_default();
    let at = time::OffsetDateTime::from_unix_timestamp(at / 1000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let (date, hour, minute) = (at.date(), at.hour(), at.minute());
    format!("{date}T{hour:02}-{minute:02}Z-{backup_id}")
}
