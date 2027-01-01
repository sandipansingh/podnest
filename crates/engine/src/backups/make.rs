use std::{
    io,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::{self as area, OWN_FOLDER},
        make_room,
    },
};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    entities::{backup_stores, backups, services},
    kinds::{BackupReason, BackupState, StoreKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};
use podnest_integrations::backup_stores::BackupStore;
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, sync::oneshot, time::timeout};
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use super::{
    Backups, BoxRead, Source,
    aside::{self, Aside},
    feed::{Overdue, counted_to_end, held},
    inside::InProject,
    own,
    project::{has_files, kind_name},
    seal,
};
use crate::host::Host;

/// How long a store may take to delete what is left of a backup.
pub(super) const PATIENCE: Duration = Duration::from_secs(60);

/// What was learned while a file went by.
#[derive(Default)]
struct Seen {
    digest: Sha256,
    /// Why reading it failed.
    error: Option<String>,
}

/// What a backup is of, ready to be copied.
enum Of {
    Database(Source),
    Files(services::Model),
    /// With its folder in the store.
    Part(String, Box<InProject>),
    Podnest,
}

/// What is in the store.
pub(super) struct Saved {
    size: u64,
    checksum: String,
    /// How large files were before they were made smaller.
    plain: Option<u64>,
}

/// Why a backup is not in its store.
pub(super) enum NotSaved {
    /// Reading the data failed, for this reason.
    Data(String),
    Store(Error),
}

impl NotSaved {
    pub(super) fn about(self, what: &str, clean: impl FnOnce(&str) -> String) -> Error {
        match self {
            Self::Data(reason) => {
                Error::conflict(format!("The {what} could not be copied: {}", clean(&reason)))
            }
            Self::Store(error) => error,
        }
    }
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

/// Why a copy does not wait on this server: the data broke off, or the disk did not take it.
fn broke_off(read: &Mutex<Seen>, error: io::Error) -> NotSaved {
    let failed = read.lock().unwrap_or_else(PoisonError::into_inner).error.take();
    let on_disk = || {
        let text = format!("The copy could not be kept on the server until it is sent: {error}");
        NotSaved::Store(Error::conflict(text))
    };
    failed.map_or_else(on_disk, NotSaved::Data)
}

/// Tells when all of the data was read without an error.
fn tell_end(data: BoxRead) -> (BoxRead, oneshot::Receiver<()>) {
    let (tell, told) = oneshot::channel();
    let end = stream::once(async move {
        tell.send(()).ok();
        Ok::<_, io::Error>(Bytes::new())
    });
    (Box::pin(data.chain(StreamReader::new(Box::pin(end)))), told)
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
        let name = OnceLock::new();
        let work = async {
            let made = match self.try_make(&row, &name).await {
                Ok(saved) => {
                    self.note_left_out(&row).await;
                    self.end(&row.id, BackupState::Done, Some(saved)).await
                }
                Err(error) => {
                    self.end(&row.id, BackupState::Failed, None).await?;
                    if let Err(error) = self.check_soon(&row.store_id).await {
                        tracing::warn!(
                            "the place of the backup {} is not checked: {error}",
                            row.id
                        );
                    }
                    Err(error)
                }
            };
            if area::is_stopped(self.engine.cx.db.read(), &row.id).await? {
                return Err(stopped());
            }
            let failed = made.as_ref().err().map(Error::public_message);
            if let Err(error) = self.tell(&row, failed.as_deref()).await {
                tracing::warn!("nobody was told how the backup {} ended: {error}", row.id);
            }
            if made.is_ok()
                && let Err(error) = self.call_outside(&row).await
            {
                // The backup is good all the same. Whoever waits for the call hears of it.
                tracing::warn!("the address of the plan of {} was not called: {error}", row.id);
            }
            if let Err(error) = self.tidy().await {
                tracing::warn!("old backups could not be tidied: {error}");
            }
            made
        };
        let made = tokio::select! {
            made = work => made,
            // The row is left alone. `tidy` ends it, unless somebody else works on it.
            () = stop.cancelled() => Err(Error::conflict("The backup was stopped.")),
        };
        if made.is_err() && area::is_stopped(self.engine.cx.db.read(), &row.id).await? {
            self.clean_up(&row, name.get()).await;
            return Err(stopped());
        }
        made
    }

    /// After a person stopped a backup. The app runs again first, because a store may take its time.
    async fn clean_up(&self, row: &backups::Model, name: Option<&String>) {
        // Without a name it ended before anything was touched.
        let Some(name) = name else { return };
        if let Err(error) = self.end_rest(row).await {
            tracing::error!("what was offline for the backup {} waits for repair: {error}", row.id);
        }
        match self.store(&row.store_id).await {
            Ok(store) => forget(&*store, name).await,
            Err(error) => tracing::warn!("a part of the backup {} may stay: {error}", row.id),
        }
    }

    /// A backup can fail because of its place or because of the data. A check tells which, so that
    /// people see a place that does not work.
    async fn check_soon(&self, store_id: &str) -> Result<()> {
        let cx = &self.engine.cx;
        let tx = cx.db.begin_write().await?;
        if let Some(store) = backup_stores::Entity::find_by_id(store_id).one(&*tx).await? {
            area::check_soon(cx, &tx, &store).await?;
        }
        tx.commit().await
    }

    /// Saves what a database in this container writes about itself.
    async fn save_dump(
        &self,
        id: &str,
        store: &dyn BackupStore,
        name: &str,
        (host, container): (&dyn Host, &str),
        dump: impl Future<Output = Result<BoxRead>>,
        clean: impl Fn(&str) -> String,
    ) -> Result<Saved> {
        let moved = Arc::new(AtomicU64::new(0));
        let work = async {
            let data = counted_to_end(dump.await?, moved.clone());
            let saved = self.save_file(id, store, name, data).await;
            saved.map_err(|failed| failed.about("database", clean))
        };
        match self.limits.watch(host, container, &moved, work).await {
            Ok(saved) => saved,
            Err(Overdue { error, still }) => {
                forget(store, name).await;
                let why = match still {
                    true => " An app may keep a table locked.",
                    false => " The place for backups may be too slow.",
                };
                let error = error.public_message();
                Err(Error::conflict(format!("The database could not be copied: {error}{why}")))
            }
        }
    }

    /// `known` gets the name of the file before anything is changed.
    async fn try_make(&self, row: &backups::Model, known: &OnceLock<String>) -> Result<Saved> {
        let of = match &row.service_id {
            Some(id) => {
                let service = self.service(id).await?;
                if let Some(part) = &row.part {
                    let database = self.in_project(&service, part).await?;
                    Of::Part(area::folder(&service.slug, Some(part)), Box::new(database))
                } else if has_files(&service) {
                    Of::Files(service)
                } else {
                    Of::Database(self.source(id).await?)
                }
            }
            None if area::is_own(row) => Of::Podnest,
            None => return Err(Error::not_found("service")),
        };
        let db = self.engine.cx.db.read();
        let place = backup_stores::Entity::find_by_id(&row.store_id).one(db).await?;
        let own = matches!(of, Of::Podnest);
        if own || place.is_some_and(|place| place.kind == StoreKind::Local) {
            let host = match &of {
                Of::Database(source) => source.host.clone(),
                Of::Files(service) => self.engine.host(&service.server_id).await?,
                Of::Part(_, database) => database.host.clone(),
                Of::Podnest => self.engine.host(LOCAL_SERVER).await?,
            };
            check_room(&*host).await?;
        }
        let store = self.store(&row.store_id).await?;
        let folder = match &of {
            Of::Database(source) => source.database.spec.name.clone(),
            Of::Files(service) => service.slug.clone(),
            Of::Part(folder, _) => folder.clone(),
            Of::Podnest => OWN_FOLDER.to_owned(),
        };
        let name = format!("{folder}/{}.backup", file_name(&row.id));
        self.start(&row.id, &name).await?;
        known.set(name.clone()).ok();
        // What an interrupted try may have left behind. Some stores keep half a file out of sight.
        let removed = timeout(PATIENCE, store.remove(&name)).await;
        if matches!(of, Of::Files(_)) && !matches!(removed, Ok(Ok(()))) {
            // A place that is away would only be noticed once the app is offline. One that only forbids
            // to delete is still good.
            let listed = timeout(PATIENCE, store.list()).await;
            listed.map_err(|_| Error::conflict("The place for backups does not answer."))??;
        }

        match &of {
            Of::Database(source) => {
                let from = (&*source.host, &*source.database.spec.name);
                let clean = |reason: &str| source.clean(reason);
                self.save_dump(&row.id, &*store, &name, from, source.dump(), clean).await
            }
            Of::Part(_, database) => {
                let from = (&*database.host, database.container());
                self.save_dump(&row.id, &*store, &name, from, database.dump(), str::to_owned).await
            }
            Of::Podnest => {
                let copy = own::copy(&self.engine.cx.db, &self.engine.config.data_dir).await?;
                let data = Box::pin(tokio::fs::File::from_std(copy));
                let saving = self.save_file(&row.id, &*store, &name, data);
                let Ok(saved) = timeout(self.limits.longest, saving).await else {
                    forget(&*store, &name).await;
                    return Err(self.limits.too_long());
                };
                saved.map_err(|failed| failed.about("database", str::to_owned))
            }
            Of::Files(service) => {
                // Before a restore it stays stopped: what it writes now would be lost.
                let runs_again = row.reason != BackupReason::BeforeRestore;
                let (mut late, mut woken) = (false, false);
                let saved = async {
                    let (copying, data) = self.copy_project(&service.id, &*store).await?;
                    let plain = copying.plain();
                    let (data, read) = tell_end(data);
                    let aside = match copying.bytes() {
                        // A place on a disk of this server is as fast.
                        Some(bytes)
                            if runs_again && store.free_bytes().await.is_none() =>
                        {
                            let below = match self.aside_below {
                                Some(percent) => percent,
                                None => aside::below(
                                    make_room::rules(self.engine.cx.db.read()).await?.percent,
                                ),
                            };
                            Aside::new(&self.engine.config.data_dir, bytes, below)
                        }
                        _ => None,
                    };
                    let saving = self.save_file_by(&row.id, &*store, &name, data, aside);
                    let mut saving = Box::pin(saving);
                    let reading = async {
                        tokio::select! {
                            biased;
                            saved = &mut saving => Some(saved),
                            Ok(()) = read, if runs_again => None,
                        }
                    };
                    let saved = timeout(self.longest_rest, reading).await;
                    let Ok(saved) = saved else {
                        // First, because Docker keeps a container whose output waits for a reader.
                        drop(saving);
                        copying.end().await?;
                        late = true;
                        let minutes = self.longest_rest.as_secs() / 60;
                        return Err(Error::conflict(format!(
                            "Copying the files took more than {minutes} minutes, so it was ended and \
                             the {} runs again. The place for backups may be too slow.",
                            kind_name(service)
                        )));
                    };
                    copying.end().await?;
                    let saved = match saved {
                        Some(saved) => saved,
                        // All files are read. A store can need long to put a large one together.
                        None => {
                            woken = self.wake(&service.id).await.is_ok();
                            let Ok(saved) = timeout(self.limits.longest, saving).await else {
                                late = true;
                                return Err(self.limits.too_long());
                            };
                            saved
                        }
                    };
                    let saved = saved
                        .map_err(|failed| failed.about(kind_name(service), str::to_owned))?;
                    Ok(Saved { plain: plain.map(|plain| plain.load(Relaxed)), ..saved })
                }
                .await;
                if runs_again && !woken {
                    self.wake(&service.id).await?;
                }
                // Last, because the store may take its time for this too.
                if late {
                    forget(&*store, &name).await;
                }
                saved
            }
        }
    }

    /// Encrypts data and puts it into a store. If that fails, nothing stays there.
    pub(super) async fn save_file(
        &self,
        backup_id: &str,
        store: &dyn BackupStore,
        name: &str,
        data: BoxRead,
    ) -> Result<Saved, NotSaved> {
        self.save_file_by(backup_id, store, name, data, None).await
    }

    /// With `aside`, all of the data is read before the store gets any of it.
    async fn save_file_by(
        &self,
        backup_id: &str,
        store: &dyn BackupStore,
        name: &str,
        data: BoxRead,
        aside: Option<Aside>,
    ) -> Result<Saved, NotSaved> {
        let (read, stored) = (Arc::default(), Arc::<Mutex<Seen>>::default());
        let (data, _held) = held(data);
        let sealed = seal::seal(&self.engine.cx.secrets, backup_id, watch(data, Arc::clone(&read)));
        let mut sealed = sealed.map_err(NotSaved::Store)?;
        if let Some(aside) = aside {
            match aside.keep(sealed).await {
                Ok(data) => sealed = data,
                Err(error) => return Err(broke_off(&read, error)),
            }
        }
        let saved = store.put(name, watch(sealed, stored.clone())).await;

        let failed = read.lock().unwrap_or_else(PoisonError::into_inner).error.take();
        if saved.is_err() || failed.is_some() {
            forget(store, name).await;
        }
        // The store only knows that its input broke off. The reason is with the data.
        if let Some(reason) = failed {
            return Err(NotSaved::Data(reason));
        }
        let size = saved.map_err(NotSaved::Store)?;
        let digest = stored.lock().unwrap_or_else(PoisonError::into_inner).digest.clone();
        let checksum = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(Saved { size, checksum, plain: None })
    }

    pub(super) async fn start(&self, id: &str, name: &str) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        if area::is_stopped(&*tx, id).await? {
            return Err(stopped());
        }
        let row = backups::ActiveModel {
            id: Set(id.to_owned()),
            state: Set(BackupState::Running),
            location: Set(Some(name.to_owned())),
            ..Default::default()
        };
        row.update(&*tx).await?;
        tx.commit().await
    }

    pub(super) async fn end(
        &self,
        id: &str,
        state: BackupState,
        file: Option<Saved>,
    ) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        // Its row says so already.
        if area::is_stopped(&*tx, id).await? {
            return Err(stopped());
        }
        let row = backups::Entity::find_by_id(id).one(&*tx).await?;
        let mut row = row.ok_or_else(|| Error::not_found("backup"))?.into_active_model();
        row.state = Set(state);
        if let Some(Saved { size, checksum, plain }) = file {
            let number = |size: u64| size.try_into().unwrap_or(i64::MAX);
            row.size_bytes = Set(Some(number(size)));
            row.plain_bytes = Set(plain.map(number));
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

fn stopped() -> Error {
    Error::conflict(area::STOPPED)
}

/// Removes what is left of a backup that failed. If the store does not answer, `tidy` and `remove`
/// try again.
pub(super) async fn forget(store: &dyn BackupStore, name: &str) {
    timeout(PATIENCE, store.remove(name)).await.ok();
}

/// Starts with the time, so that people find the right file in their store.
pub(super) fn file_name(backup_id: &str) -> String {
    let at = created_at_ms(backup_id).unwrap_or_default();
    let at = time::OffsetDateTime::from_unix_timestamp(at / 1000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let (date, hour, minute) = (at.date(), at.hour(), at.minute());
    format!("{date}T{hour:02}-{minute:02}Z-{backup_id}")
}
