//! Makes a backup out of a file that a person sent, such as one of `pg_dump`.
//!
//! The file goes into an empty database in a container without a network, in the same version as the
//! real one. What comes out of that is the backup. So a file can be whatever the database's own tools
//! write, and it is known to fit before anybody restores it. The real database is not touched.

use std::{
    ffi::{CStr, CString},
    fs,
    io::{self, BufReader, ErrorKind, Read, Seek},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
    sync::{Arc, OnceLock, atomic::AtomicU64},
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use flate2::bufread::MultiGzDecoder;
use futures_util::{StreamExt, TryStreamExt};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::{
            FROM_FILE, FROM_FILE_FOLDER, Subject, dump_file, dumps, folder, is_named, open_jobs,
            verify_later,
        },
        databases::Settings,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::backups,
    kinds::{BackupState, JobKind},
};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use tokio::{
    io::{copy, sink},
    sync::mpsc,
};
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use super::{
    Backups, BoxRead, Source, backup_id,
    feed::{Limits, counted},
    inside::Reader,
    make::{check_room, file_name, forget},
    verify::{check_disk, memory, no_room, prepare_part, remove, start_part, until},
};
use crate::{
    Engine,
    host::RESERVED_BYTES,
    work::{Every, Handler},
};

/// What broke off or was never used goes after this time.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// Not even 5 GB take this long. A file can also hold a program that never ends.
const LONGEST: Duration = Duration::from_secs(3 * 60 * 60);
/// Both the file and what the database makes of it need room, and some has to be left.
const PART_OF_DISK: u64 = 3;
/// More often than for a check, because a file can grow a lot in a moment.
const LOOK_AT_DISK_EVERY: Duration = Duration::from_secs(1);
const PIECE: usize = 64 * 1024;

inventory::submit! {
    Handler {
        kind: JobKind::Backup,
        name: FROM_FILE,
        run: |engine, job, stop| Box::pin(async move {
            let trial = job.payload["trial"].as_str();
            let trial = trial.ok_or_else(|| Error::not_found("backup"))?;
            let database = job.payload["database"].as_str();
            let backups = Backups::new(&engine);
            backups.take_file(backup_id(&job)?, trial, database, LONGEST, &stop).await
        }),
    }
}

inventory::submit! {
    Every {
        name: "backups.files",
        seconds: 10 * 60,
        run: |engine| Box::pin(async move { remove_old(&engine).await }),
    }
}

impl Backups<'_> {
    /// Makes the backup, whose row is already saved. It can be called again after it was interrupted.
    pub async fn take_file(
        &self,
        id: &str,
        trial: &str,
        database: Option<&str>,
        longest: Duration,
        stop: &CancellationToken,
    ) -> Result<()> {
        let row = self.find(id).await?;
        let service_id = row.service_id.as_deref().ok_or_else(|| Error::not_found("database"))?;
        let file = dump_file(&self.engine.config.data_dir, service_id, id);
        if row.state == BackupState::Done {
            return remove_file(&file);
        }
        let host = self.engine.host(&self.service(service_id).await?.server_id).await?;
        // What an interrupted try may have left behind.
        remove(&*host, trial).await?;
        let made = self.read_file(&row, service_id, &file, (trial, database), longest, stop).await;
        if let Err(error) = remove(&*host, trial).await {
            // `clear` does it later.
            tracing::warn!("the container {trial} could not be removed: {error}");
        }
        // Another worker may have the job now.
        if made.is_err() && stop.is_cancelled() {
            return made.map(drop);
        }
        let end = if made.is_ok() { BackupState::Done } else { BackupState::Failed };
        let (made, failed) = match made {
            Ok(made) => (Some(made), None),
            Err(error) => (None, Some(error)),
        };
        self.end(id, end, made).await?;
        remove_file(&file)?;
        if let Some(error) = failed {
            return Err(error);
        }
        // Now also whether it can be restored.
        let cx = &self.engine.cx;
        let tx = cx.db.begin_write().await?;
        if let Ok(subject) = Subject::find(&*tx, service_id).await
            && let Ok(subject) = subject.only(row.part.clone())
        {
            verify_later(cx, &tx, id, &subject).await?;
        }
        tx.commit().await
    }

    async fn read_file(
        &self,
        row: &backups::Model,
        service_id: &str,
        file: &Path,
        (trial, database): (&str, Option<&str>),
        longest: Duration,
        stop: &CancellationToken,
    ) -> Result<(u64, String)> {
        let service = self.service(service_id).await?;
        let host = self.engine.host(&service.server_id).await?;
        let opened = open(&dumps(&self.engine.config.data_dir), file)?;
        let size = opened.metadata()?.len();
        check_disk(&*host, size).await?;
        // Podnest's own server has the file, and perhaps the place for the backup.
        let own = self.engine.host(LOCAL_SERVER).await?;
        check_room(&*own).await?;
        let free = host.disk().await?.free_bytes.saturating_sub(RESERVED_BYTES);

        let empty = match &row.part {
            Some(part) => {
                let mut reader = self.reader(&service, part, database).await?;
                prepare_part(&*host, &mut reader.trial, trial).await?;
                Empty::Part(Box::new(reader))
            }
            None => {
                let mut source = self.copy_of(&service, &host, trial).await?;
                let spec = &mut source.database.spec;
                spec.memory_mb = memory(&*host, spec.memory_mb).await?;
                let image = Settings::read(&service)?.limits.image;
                Empty::Own { source: Box::new(source), service_id: service.id.clone(), image }
            }
        };
        let moved = Arc::new(AtomicU64::new(0));
        let data = counted(unpacked(opened)?, moved.clone());
        let folder = folder(&format!("{}{FROM_FILE_FOLDER}", service.slug), row.part.as_deref());
        let name = format!("{folder}/{}.backup", file_name(&row.id));
        let store = self.store(&row.store_id).await?;
        self.start(&row.id, &name).await?;
        // What an interrupted try may have left behind. Some stores keep half a file out of sight.
        forget(&*store, &name).await;

        empty.start(trial, stop).await?;
        let work = async {
            empty.import(data, free / PART_OF_DISK).await?;
            // It all fits on this disk, so more than that is not what the database holds.
            let dump = at_most(counted(empty.dump().await?, moved.clone()), free);
            let saved = self.save_file(&row.id, &*store, &name, dump).await;
            saved.map_err(|failed| failed.about("data of the file", |reason| empty.clean(reason)))
        };
        let limits = Limits { longest, ..self.limits };
        let container = empty.container();
        let work = async {
            tokio::select! {
                made = limits.watch(&*host, container, &moved, work) => made.unwrap_or_else(|overdue| {
                    let why = overdue.error.public_message();
                    Err(Error::conflict(format!("The file could not be turned into a backup: {why}")))
                }),
                error = no_room(&*host, LOOK_AT_DISK_EVERY) => Err(error),
                error = no_room(&*own, LOOK_AT_DISK_EVERY) => Err(error),
            }
        };
        let made = until(stop, work).await;
        if made.is_err() {
            forget(&*store, &name).await;
        }
        let gone = match host.state(container).await {
            Ok(state) => state.is_none_or(|state| state.out_of_memory),
            Err(_) => false,
        };
        made.map_err(|error| match gone {
            true => Error::conflict(
                "The database ran out of memory while it read the file. Give it more memory and try \
                 again.",
            ),
            false => error,
        })
    }
}

/// The empty database that reads the file.
enum Empty {
    Own {
        source: Box<Source>,
        service_id: String,
        image: Option<String>,
    },
    /// For one inside a project.
    Part(Box<Reader>),
}

impl Empty {
    fn container(&self) -> &str {
        match self {
            Self::Own { source, .. } => &source.database.spec.name,
            Self::Part(reader) => &reader.trial.spec.name,
        }
    }

    async fn start(&self, trial: &str, stop: &CancellationToken) -> Result<()> {
        match self {
            Self::Own { source, service_id, image } => {
                source.start_empty(service_id, trial, image.clone(), stop).await
            }
            Self::Part(reader) => start_part(&*reader.host, &reader.trial, stop).await,
        }
    }

    async fn dump(&self) -> Result<BoxRead> {
        match self {
            Self::Own { source, .. } => source.dump().await,
            Self::Part(reader) => reader.dump(),
        }
    }

    /// Without the password, which nobody needs to see.
    fn clean(&self, text: &str) -> String {
        match self {
            Self::Own { source, .. } => source.clean(text),
            Self::Part(_) => text.trim().to_owned(),
        }
    }

    async fn import(&self, data: BoxRead, most: u64) -> Result<()> {
        // The command only sees that its input ended.
        let failed = Arc::new(OnceLock::new());
        let data = note_error(at_most(data, most), failed.clone());
        let mut output = match self {
            Self::Own { source, .. } => {
                let (engine, spec) = (&source.database.engine, &source.database.spec);
                source.host.exec_stream_with(&spec.name, &engine.import(spec), Some(data)).await?
            }
            Self::Part(reader) => reader.import(data).await?,
        };
        let read = copy(&mut output, &mut sink()).await;
        match failed.get() {
            None => {}
            Some(ErrorKind::FileTooLarge) => {
                return Err(Error::conflict(
                    "What is in the file is too large for the free disk space of the server.",
                ));
            }
            Some(_) => {
                return Err(Error::conflict(
                    "The file is damaged or not complete, so it cannot be unpacked.",
                ));
            }
        }
        read.map_err(|error| {
            let reason = self.clean(&error.to_string());
            Error::conflict(format!("The file could not be read: {reason}"))
        })?;
        match self {
            Self::Own { source, .. } => source.wait().await,
            Self::Part(_) => Ok(()),
        }
    }
}

/// Ends with an error instead of giving more than this.
fn at_most(data: BoxRead, most: u64) -> BoxRead {
    let mut left = most;
    let data = ReaderStream::with_capacity(data, PIECE).map(move |piece| {
        let piece = piece?;
        left = left.checked_sub(piece.len() as u64).ok_or(ErrorKind::FileTooLarge)?;
        Ok::<_, io::Error>(piece)
    });
    Box::pin(StreamReader::new(data))
}

/// Keeps the kind of the error that ends the data.
fn note_error(data: BoxRead, failed: Arc<OnceLock<ErrorKind>>) -> BoxRead {
    let data = ReaderStream::with_capacity(data, PIECE).inspect_err(move |error| {
        failed.set(error.kind()).ok();
    });
    Box::pin(StreamReader::new(data))
}

/// `web` faces the internet and can write here, so a link must not make `engine` open another file.
/// Opening a pipe must not wait for somebody to write into it.
fn open(dumps: &Path, file: &Path) -> Result<fs::File> {
    let is_folder = |path: &Path| path.symlink_metadata().is_ok_and(|path| path.is_dir());
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let real = is_folder(dumps) && file.parent().is_some_and(is_folder);
    match fs::OpenOptions::new().read(true).custom_flags(flags).open(file) {
        Ok(opened) if real && opened.metadata()?.is_file() => Ok(opened),
        _ => Err(Error::conflict("The file is gone. Please send it again.")),
    }
}

fn remove_file(file: &Path) -> Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// What the file holds, out of gzip if it is in it. Other packers are named, because the error of a
/// database that reads such a file helps nobody.
fn unpacked(mut file: fs::File) -> Result<BoxRead> {
    let mut start = [0; 16];
    let mut count = 0;
    while count < start.len() {
        match file.read(&mut start[count..])? {
            0 => break,
            more => count += more,
        }
    }
    file.rewind()?;
    let start = &start[..count];
    let packers: [(&[u8], &str); 4] = [
        (b"7z\xbc\xaf\x27\x1c", "7z"),
        (b"\xfd7zXZ\0", "xz"),
        (b"BZh", "bzip2"),
        (b"\x28\xb5\x2f\xfd", "zstd"),
    ];
    if let Some((_, name)) = packers.iter().find(|(magic, _)| start.starts_with(magic)) {
        return Err(Error::conflict(format!(
            "This file is packed with {name}. Unpack it first, or use gzip."
        )));
    }
    if b"podnest-backup-1\n".starts_with(start) && count == 16 {
        return Err(Error::conflict(
            "This is an encrypted file of Podnest itself, which only the Podnest that made it can \
             open. Use \"Download\" at the backup there, and load that file.",
        ));
    }
    if !start.starts_with(&[0x1f, 0x8b]) {
        return Ok(Box::pin(tokio::fs::File::from_std(file)));
    }
    let (to, from) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        let mut data = MultiGzDecoder::new(BufReader::with_capacity(PIECE, file));
        loop {
            let mut piece = vec![0; PIECE];
            let read = data.read(&mut piece).map(|count| {
                piece.truncate(count);
                Bytes::from(piece)
            });
            let last = !matches!(&read, Ok(piece) if !piece.is_empty());
            // An error is sent, so that half a file never looks like a whole one.
            if (last && read.is_ok()) || to.blocking_send(read).is_err() || last {
                return;
            }
        }
    });
    let pieces = futures_util::stream::unfold(from, async |mut from| {
        let piece: Option<io::Result<Bytes>> = from.recv().await;
        piece.map(|piece| (piece, from))
    });
    Ok(Box::pin(StreamReader::new(Box::pin(pieces))))
}

/// Removes files that no job will read: those that broke off with a crash, and those of databases
/// that are gone. Every name is looked up in a folder that is already open, because `web` could put a
/// link in place of a folder at any moment.
async fn remove_old(engine: &Engine) -> Result<()> {
    let Ok(top) = open_folder(rustix::fs::CWD, dumps(&engine.config.data_dir)) else {
        return Ok(());
    };
    for service in names(&top)? {
        // The others still need their turn.
        if let Err(error) = clean(engine, &top, &service).await {
            tracing::warn!("some old files for databases stay: {error}");
        }
    }
    Ok(())
}

fn open_folder(place: impl AsFd, path: impl rustix::path::Arg) -> io::Result<OwnedFd> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(rustix::fs::openat(place, path, flags, Mode::empty())?)
}

fn names(folder: &OwnedFd) -> io::Result<Vec<CString>> {
    let names = Dir::read_from(folder)?.map(|entry| Ok(entry?.file_name().to_owned()));
    let names: io::Result<Vec<CString>> = names.collect();
    Ok(names?.into_iter().filter(|name| !matches!(name.to_bytes(), b"." | b"..")).collect())
}

/// One entry of the folder with the files, which holds a folder for each database.
async fn clean(engine: &Engine, top: &OwnedFd, service: &CStr) -> Result<()> {
    let is_old = |place: &OwnedFd, name: &CStr| -> io::Result<(bool, FileType)> {
        let about = rustix::fs::statat(place, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let changed = SystemTime::UNIX_EPOCH + Duration::from_secs(about.st_mtime.max(0) as u64);
        let age = SystemTime::now().duration_since(changed);
        Ok((age.is_ok_and(|age| age >= KEEP), FileType::from_raw_mode(about.st_mode)))
    };
    let (old, kind) = is_old(top, service)?;
    if kind != FileType::Directory {
        return Ok(rustix::fs::unlinkat(top, service, AtFlags::empty()).map_err(io::Error::from)?);
    }
    let folder = open_folder(top, service)?;
    let mut last = Ok(());
    for file in names(&folder)? {
        if !is_old(&folder, &file).is_ok_and(|(old, _)| old) {
            continue;
        }
        // Asked now, because a job may have been saved just before.
        let jobs = open_jobs(engine.cx.db.read()).await?;
        let id = file.to_str().unwrap_or_default().split('.').next().unwrap_or_default();
        if !is_named(&jobs, id)
            && let Err(error) = rustix::fs::unlinkat(&folder, &*file, AtFlags::empty())
        {
            last = Err(io::Error::from(error).into());
        }
    }
    // Only an empty one goes. If a file comes at this moment, its sender is asked to try again.
    if old && names(&folder)?.is_empty() {
        rustix::fs::unlinkat(top, service, AtFlags::REMOVEDIR).ok();
    }
    last
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    #[tokio::test]
    async fn a_small_file_that_becomes_a_huge_one_is_stopped() {
        let read = async |most| {
            let failed = Arc::new(OnceLock::new());
            let zeros: BoxRead = Box::pin(tokio::io::repeat(0).take(1_000_000));
            let mut data = note_error(at_most(zeros, most), failed.clone());
            let read = copy(&mut data, &mut sink()).await.ok();
            (read, failed.get().copied())
        };
        assert_eq!(read(1_000_000).await, (Some(1_000_000), None));
        assert_eq!(read(999_999).await, (None, Some(ErrorKind::FileTooLarge)));
    }
}
