//! Writes the files with older logs, and keeps them within their limits.
//!
//! `state.json` says how far each container's log was saved, and how long the open file is. It is
//! replaced after every batch, so a batch counts either as a whole or not at all: what a crash left
//! behind it in the open file is cut off before the next one.
//!
//! `web` can write into the data folder too, and it faces the internet. So a folder is opened once,
//! without following a link, and every file is then looked up in that open folder.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::UNIX_EPOCH,
};

use flate2::{Compression, write::GzEncoder};
use podnest_actions::areas::old_logs::{
    DAY_MS, Keep, LONGEST_STATE, STATE, SavedLine, folder, open_name, packed_name, segments,
};
use podnest_core::{Error, OrInternal, Result};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use tokio::{sync::OwnedMutexGuard, task::spawn_blocking};

use crate::log_export::follow::Position;

const NEW_STATE: &str = "state.tmp";
const PACKING: &str = "packing.tmp";
/// Containers of one service whose place is remembered. The ones that wrote last stay.
const MOST_CONTAINERS: usize = 200;

/// The limits, smaller in tests.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The open file is packed when it is this long.
    pub file: u64,
    /// All files of one service.
    pub service: u64,
    /// The files of all services.
    pub together: u64,
    /// With less than this free on the disk, nothing is saved.
    pub free: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// The file that is written to.
    number: u64,
    /// How much of it counts.
    bytes: u64,
    /// The times of the first and the last line in it.
    times: Option<(i64, i64)>,
    /// What a container that is not known here wrote before then is not saved. Only after the
    /// state was lost, so that nothing is saved twice.
    since: i64,
    /// How often everything was deleted, as in `Keep`.
    #[serde(default)]
    clears: u64,
    containers: BTreeMap<String, Position>,
}

/// The logs of all services on the disk.
#[derive(Clone, Debug)]
pub struct Store {
    data_dir: PathBuf,
    limits: Limits,
}

type Locks = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
static LOCKS: LazyLock<Locks> = LazyLock::new(Mutex::default);

/// Held by whoever changes the files of a service.
async fn lock(service_id: &str) -> OwnedMutexGuard<()> {
    let lock = {
        let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(service_id.to_owned()).or_default().clone()
    };
    lock.lock_owned().await
}

impl Store {
    pub fn new(data_dir: PathBuf, limits: Limits) -> Self {
        Self { data_dir, limits }
    }

    /// Runs `work` with the open folder of a service, while nobody else changes it.
    async fn with<T: Send + 'static>(
        &self,
        service_id: &str,
        make: bool,
        work: impl FnOnce(&Folder, Limits) -> Result<T> + Send + 'static,
    ) -> Result<Option<T>> {
        let held = lock(service_id).await;
        let (store, id) = (self.clone(), service_id.to_owned());
        // It goes on if whoever waits for it is gone, so it keeps the lock itself.
        spawn_blocking(move || {
            let _held = held;
            let Some(folder) = store.open(&id, make)? else { return Ok(None) };
            work(&folder, store.limits).map(Some)
        })
        .await
        .internal()?
    }

    fn open(&self, service_id: &str, make: bool) -> Result<Option<Folder>> {
        let top = folder(&self.data_dir);
        if make {
            make_folder(&top)?;
        }
        let Some(top) = Folder::open(&top)? else { return Ok(None) };
        let own = top.path.join(service_id);
        if make {
            make_folder(&own)?;
        }
        Ok(Folder::open(&own)?)
    }

    /// Up to where the log of a container was saved.
    pub async fn position(&self, service_id: &str, container: &str) -> Result<Position> {
        let container = container.to_owned();
        let position = self.with(service_id, false, move |folder, _| {
            let state = folder.state()?;
            let start = Position { at_ms: state.since, lines: 0 };
            Ok(state.containers.get(&container).copied().unwrap_or(start))
        });
        Ok(position.await?.unwrap_or_default())
    }

    /// Saves lines of one container, which end at `position`. All or none of them. `clears` is what
    /// the setting said when the lines were read.
    pub async fn add(
        &self,
        service_id: &str,
        container: &str,
        lines: Vec<SavedLine>,
        position: Position,
        clears: u64,
    ) -> Result<()> {
        let container = container.to_owned();
        let add = move |folder: &Folder, limits: Limits| {
            let disk = rustix::fs::statvfs(&folder.path).internal()?;
            if disk.f_bavail * disk.f_frsize < limits.free {
                return Err(Error::conflict("The disk is almost full, so no more logs are saved."));
            }
            let mut state = folder.state()?;
            if state.clears > clears {
                return Err(Error::conflict("The older logs were deleted meanwhile."));
            }
            folder.clear(&mut state, clears)?;
            folder.write(&mut state, &lines)?;
            state.containers.insert(container, position);
            while state.containers.len() > MOST_CONTAINERS {
                let oldest = state.containers.iter().min_by_key(|(_, position)| **position);
                let Some(oldest) = oldest.map(|(id, _)| id.clone()) else { break };
                state.containers.remove(&oldest);
            }
            folder.save(&state)?;
            if state.bytes >= limits.file {
                folder.pack(&mut state)?;
                folder.shorten(&mut state, limits.service)?;
            }
            Ok(())
        };
        self.with(service_id, true, add).await.map(drop)
    }

    /// Deletes what is too old, or was cleared. Without `keep` the service is gone, and all goes.
    pub async fn tidy(&self, service_id: &str, keep: Option<Keep>, now_ms: i64) -> Result<()> {
        let Some(keep) = keep else { return self.remove(service_id).await };
        let tidy = move |folder: &Folder, limits: Limits| {
            let mut state = folder.state()?;
            folder.clear(&mut state, keep.clears)?;
            // A quiet app may never fill a file, and only whole files are deleted.
            if state.times.is_some_and(|(from, _)| from < now_ms - DAY_MS) {
                folder.pack(&mut state)?;
            }
            let oldest = keep.oldest(now_ms);
            for segment in segments(&folder.path)? {
                let open = state.times.filter(|_| segment.number == state.number);
                // One that was open when the state was lost does not say when its lines are from.
                let unknown = || (0, changed_at(&segment.path));
                let (_, to) = segment.times.or(open).unwrap_or_else(unknown);
                if to < oldest {
                    folder.delete(&mut state, segment.number, &segment.path)?;
                }
            }
            folder.shorten(&mut state, limits.service)
        };
        self.with(service_id, false, tidy).await.map(drop)
    }

    async fn remove(&self, service_id: &str) -> Result<()> {
        let held = lock(service_id).await;
        let (top, id) = (folder(&self.data_dir), service_id.to_owned());
        spawn_blocking(move || {
            let _held = held;
            let Some(top) = Folder::open(&top)? else { return Ok(()) };
            let own = top.path.join(id);
            let is_folder = own.symlink_metadata().is_ok_and(|own| own.is_dir());
            // Neither of them follows a link.
            let gone = if is_folder { fs::remove_dir_all(own) } else { fs::remove_file(own) };
            Ok(or_gone(gone)?)
        })
        .await
        .internal()?
    }

    /// The IDs of all services that have a folder.
    pub fn services(&self) -> Result<Vec<String>> {
        let Some(top) = Folder::open(&folder(&self.data_dir))? else { return Ok(Vec::new()) };
        let names = fs::read_dir(&top.path)?.map(|entry| Ok(entry?.file_name().into_string().ok()));
        Ok(names.collect::<io::Result<Vec<_>>>()?.into_iter().flatten().collect())
    }

    /// Keeps all logs together below their limit. The team with the most loses the oldest lines of
    /// its largest service. So neither one busy app nor many of them push out the logs of others.
    /// `teams` says whose each service is.
    pub async fn shorten_all(&self, teams: &HashMap<String, String>) -> Result<()> {
        let mut sizes = Vec::new();
        for service in self.services()? {
            let size = self.with(&service, false, |folder, _| folder.size()).await?;
            sizes.push((size.unwrap_or_default(), service));
        }
        let mut together: u64 = sizes.iter().map(|(size, _)| size).sum();
        while together > self.limits.together {
            let mut of_teams = BTreeMap::<Option<&String>, u64>::new();
            for (size, service) in &sizes {
                *of_teams.entry(teams.get(service)).or_default() += size;
            }
            let largest = of_teams.into_iter().max_by_key(|(_, size)| *size).map(|(team, _)| team);
            let own = sizes.iter_mut().filter(|(_, service)| largest == Some(teams.get(service)));
            let Some((size, service)) = own.max().filter(|(size, _)| *size > 0) else { break };
            let less = self.with(service, false, |folder, _| {
                let mut state = folder.state()?;
                if let Some(oldest) = segments(&folder.path)?.first() {
                    folder.delete(&mut state, oldest.number, &oldest.path)?;
                }
                folder.size()
            });
            let less = less.await?.unwrap_or_default();
            // Without this, a file that cannot be deleted would keep it here for ever.
            let freed = size.saturating_sub(less);
            together = together.saturating_sub(if freed == 0 { *size } else { freed });
            *size = if freed == 0 { 0 } else { less };
        }
        Ok(())
    }
}

fn make_folder(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        made => made,
    }
}

fn or_gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// When a file was written to, or 0 if nobody can tell.
fn changed_at(path: &Path) -> i64 {
    let changed = path.symlink_metadata().and_then(|file| file.modified()).ok();
    let changed = changed.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    changed.map_or(0, |at| at.as_millis() as i64)
}

/// An open folder. Its path leads there however its name changes meanwhile.
struct Folder {
    path: PathBuf,
    _open: OwnedFd,
}

impl Folder {
    /// `None` if there is none, or something else with its name.
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match rustix::fs::open(path, flags, Mode::empty()) {
            Ok(open) => {
                let path = format!("/proc/self/fd/{}/.", open.as_raw_fd()).into();
                Ok(Some(Self { path, _open: open }))
            }
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn file(&self, name: &str, options: &mut OpenOptions) -> io::Result<File> {
        // Opening a pipe must not wait for somebody at its other end.
        let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
        let file = options.mode(0o600).custom_flags(flags).open(self.path.join(name))?;
        if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
    }

    /// Always one that can be written to, whatever a crash or somebody else left there.
    fn state(&self) -> Result<State> {
        let read = || -> io::Result<Option<State>> {
            let file = match self.file(STATE, OpenOptions::new().read(true)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                file => file?,
            };
            let mut text = Vec::new();
            file.take(LONGEST_STATE).read_to_end(&mut text)?;
            Ok(serde_json::from_slice(&text).ok())
        };
        let known = read()?;
        let files = segments(&self.path)?;
        let newest_packed = files.iter().rfind(|file| file.is_packed());
        let last = files.last().map_or(0, |file| file.number);
        let next = |state: State| State { number: last + 1, bytes: 0, times: None, ..state };
        Ok(match known {
            // It stopped between packing a file and saying so.
            Some(state) if newest_packed.is_some_and(|file| file.number >= state.number) => {
                next(state)
            }
            Some(state) => state,
            None if files.is_empty() => State { number: 1, ..State::default() },
            None => {
                let packed = newest_packed.and_then(|file| file.times).map_or(0, |(_, to)| to);
                let open = files.last().filter(|file| !file.is_packed());
                let changed = open.map_or(0, |file| changed_at(&file.path));
                next(State { since: packed.max(changed), ..State::default() })
            }
        })
    }

    /// Deletes all files, whatever the times in them say, if that was asked for since the last time.
    fn clear(&self, state: &mut State, clears: u64) -> Result<()> {
        if state.clears >= clears {
            return Ok(());
        }
        let files = segments(&self.path)?;
        for file in &files {
            or_gone(fs::remove_file(&file.path))?;
        }
        let last = files.last().map_or(0, |file| file.number).max(state.number);
        (state.number, state.bytes, state.times) = (last + 1, 0, None);
        // Said only now. After a crash in the middle, it is done once more.
        state.clears = clears;
        self.save(state)
    }

    fn save(&self, state: &State) -> Result<()> {
        let mut new = self.file(NEW_STATE, OpenOptions::new().write(true).create(true))?;
        new.set_len(0)?;
        new.write_all(&serde_json::to_vec(state).internal()?)?;
        Ok(fs::rename(self.path.join(NEW_STATE), self.path.join(STATE))?)
    }

    /// Adds lines to the open file. They count once the state is saved.
    fn write(&self, state: &mut State, lines: &[SavedLine]) -> Result<()> {
        let name = open_name(state.number);
        let mut file = self.file(&name, OpenOptions::new().write(true).create(true))?;
        // After a power cut it can be shorter than the state says.
        state.bytes = state.bytes.min(file.metadata()?.len());
        file.set_len(state.bytes)?;
        file.seek(SeekFrom::End(0))?;
        let mut text = Vec::new();
        for line in lines {
            serde_json::to_writer(&mut text, line).internal()?;
            text.push(b'\n');
            let (from, to) = state.times.unwrap_or((line.at_ms, line.at_ms));
            state.times = Some((from.min(line.at_ms), to.max(line.at_ms)));
        }
        file.write_all(&text)?;
        state.bytes += text.len() as u64;
        Ok(())
    }

    /// Packs the open file and begins the next one.
    fn pack(&self, state: &mut State) -> Result<()> {
        if let Some(times) = state.times {
            let name = open_name(state.number);
            let file = self.file(&name, OpenOptions::new().read(true))?;
            let packed = self.file(PACKING, OpenOptions::new().write(true).create(true))?;
            packed.set_len(0)?;
            let mut packed = GzEncoder::new(packed, Compression::default());
            io::copy(&mut file.take(state.bytes), &mut packed)?;
            packed.finish()?.sync_all()?;
            let done = self.path.join(packed_name(state.number, times));
            fs::rename(self.path.join(PACKING), done)?;
        }
        self.next(state)
    }

    fn next(&self, state: &mut State) -> Result<()> {
        let old = open_name(state.number);
        (state.number, state.bytes, state.times) = (state.number + 1, 0, None);
        self.save(state)?;
        Ok(or_gone(fs::remove_file(self.path.join(old)))?)
    }

    /// Deletes a file, also the open one.
    fn delete(&self, state: &mut State, number: u64, path: &Path) -> Result<()> {
        if number == state.number {
            return self.next(state);
        }
        Ok(or_gone(fs::remove_file(path))?)
    }

    fn size(&self) -> Result<u64> {
        Ok(segments(&self.path)?.iter().map(|file| file.bytes).sum())
    }

    /// Deletes the oldest files until the rest fits.
    fn shorten(&self, state: &mut State, most: u64) -> Result<()> {
        let mut size = self.size()?;
        for file in segments(&self.path)? {
            if size <= most {
                break;
            }
            self.delete(state, file.number, &file.path)?;
            size -= file.bytes;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
