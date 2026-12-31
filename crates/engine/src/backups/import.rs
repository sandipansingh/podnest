//! Makes a backup out of a file that a person sent, such as one of `pg_dump`.
//!
//! The file goes into an empty database in a container without a network, in the same version as the
//! real one. What comes out of that is the backup. So a file can be whatever the database's own tools
//! write, and it is known to fit before anybody restores it. The real database is not touched.

use std::{
    fs,
    io::{self, BufReader, ErrorKind, Read, Seek},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use flate2::bufread::MultiGzDecoder;
use podnest_actions::areas::{
    backups::{
        FROM_FILE, FROM_FILE_FOLDER, Subject, dump_file, dumps, is_named, open_jobs, verify_later,
    },
    databases::Settings,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::backups,
    kinds::{BackupState, JobKind},
};
use rustix::fs::OFlags;
use tokio::{
    io::{copy, sink},
    sync::mpsc,
};
use tokio_util::{io::StreamReader, sync::CancellationToken};

use super::{
    Backups, BoxRead, Source, backup_id,
    make::{check_room, file_name},
    verify::{check_disk, memory, no_room, note_errors, remove, until},
};
use crate::{
    Engine,
    work::{Every, Handler},
};

/// What broke off or was never used goes after this time.
const KEEP: Duration = Duration::from_secs(60 * 60);
const PIECE: usize = 64 * 1024;

inventory::submit! {
    Handler {
        kind: JobKind::Backup,
        name: FROM_FILE,
        run: |engine, job, stop| Box::pin(async move {
            let trial = job.payload["trial"].as_str();
            let trial = trial.ok_or_else(|| Error::not_found("backup"))?;
            Backups::new(&engine).from_file(backup_id(&job)?, trial, &stop).await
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
    async fn from_file(&self, id: &str, trial: &str, stop: &CancellationToken) -> Result<()> {
        let row = self.find(id).await?;
        let service_id = row.service_id.as_deref().ok_or_else(|| Error::not_found("database"))?;
        let file = dump_file(&self.engine.config.data_dir, service_id, id);
        if row.state == BackupState::Done {
            return remove_file(&file);
        }
        let host = self.engine.host(&self.service(service_id).await?.server_id).await?;
        // What an interrupted try may have left behind.
        remove(&*host, trial).await?;
        let made = self.read_file(&row, service_id, &file, trial, stop).await;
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
        if let Ok(subject) = Subject::find(&*tx, service_id).await {
            verify_later(cx, &tx, id, &subject).await?;
        }
        tx.commit().await
    }

    async fn read_file(
        &self,
        row: &backups::Model,
        service_id: &str,
        file: &Path,
        trial: &str,
        stop: &CancellationToken,
    ) -> Result<(u64, String)> {
        let service = self.service(service_id).await?;
        let host = self.engine.host(&service.server_id).await?;
        let opened = open(&dumps(&self.engine.config.data_dir), file)?;
        let size = opened.metadata()?.len();
        check_disk(&*host, size).await?;
        check_room(&*self.engine.host(podnest_actions::LOCAL_SERVER).await?).await?;

        let mut source = self.copy_of(&service, &host, trial).await?;
        source.database.spec.memory_mb = memory(&*host, source.database.spec.memory_mb).await?;
        let data = unpacked(opened)?;
        let image = Settings::read(&service)?.limits.image;
        let name = format!("{}{FROM_FILE_FOLDER}/{}.backup", service.slug, file_name(&row.id));
        let store = self.store(&row.store_id).await?;
        self.start(&row.id, &name).await?;
        // What an interrupted try may have left behind. Some stores keep half a file out of sight.
        store.remove(&name).await.ok();

        source.start_empty(&service.id, trial, image, stop).await?;
        let work = async {
            source.import(data).await?;
            let saved = self.save_file(&row.id, &*store, &name, source.dump().await?).await;
            saved.map_err(|failed| failed.about("data of the file", |reason| source.clean(reason)))
        };
        let work = async {
            tokio::select! {
                made = work => made,
                error = no_room(&*host) => Err(error),
            }
        };
        let made = until(stop, work).await;
        if made.is_err() {
            store.remove(&name).await.ok();
        }
        let gone = match host.state(&source.database.spec.name).await {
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

impl Source {
    async fn import(&self, data: BoxRead) -> Result<()> {
        let (engine, spec) = (&self.database.engine, &self.database.spec);
        // The command only sees that its input ended.
        let damaged = Arc::new(AtomicBool::new(false));
        let data = note_errors(data, damaged.clone());
        let command = engine.import(spec);
        let mut output = self.host.exec_stream_with(&spec.name, &command, Some(data)).await?;
        let read = copy(&mut output, &mut sink()).await;
        if damaged.load(Ordering::Relaxed) {
            return Err(Error::conflict(
                "The file is damaged or not complete, so it cannot be unpacked.",
            ));
        }
        read.map_err(|error| {
            let reason = self.clean(&error.to_string());
            Error::conflict(format!("The file could not be read: {reason}"))
        })?;
        self.wait().await
    }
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
/// that are gone.
async fn remove_old(engine: &Engine) -> Result<()> {
    let folder = dumps(&engine.config.data_dir);
    if !folder.symlink_metadata().is_ok_and(|folder| folder.is_dir()) {
        return Ok(());
    }
    for service in fs::read_dir(folder)? {
        let service = service?;
        if !service.file_type()?.is_dir() {
            fs::remove_file(service.path())?;
            continue;
        }
        for file in fs::read_dir(service.path())? {
            let file = file?;
            let age = SystemTime::now().duration_since(file.metadata()?.modified()?);
            if age.is_ok_and(|age| age < KEEP) {
                continue;
            }
            // Asked now, because a job may have been saved just before.
            let jobs = open_jobs(engine.cx.db.read()).await?;
            let path = file.path();
            let id = path.file_stem().and_then(|id| id.to_str()).unwrap_or_default();
            if !is_named(&jobs, id)
                && let Err(error) = fs::remove_file(&path)
            {
                tracing::warn!("an old file for a database stays: {error}");
            }
        }
    }
    Ok(())
}
