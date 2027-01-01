//! Backups of a single database inside a Compose project, while the project runs.
//!
//! The content of a backup is one line that says what it holds, then the copy of each part in
//! pieces, and a mark at the end. A piece starts with its length in four bytes, and a length of
//! zero ends the part.

use std::{
    io,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_core::{ContainerCommand, ContainerSpec, Error, OrInternal, Result, new_id};
use podnest_db::entities::services;
use podnest_integrations::databases::Inside;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader, copy, sink},
    sync::Mutex,
    time::{Instant, sleep, timeout},
};
use tokio_util::io::{ReaderStream, StreamReader};

use super::{
    Backups, BoxRead,
    feed::{Limits, Overdue, counted},
    restore::{LOCKED, NotLoaded},
};
use crate::{
    Engine,
    compose::{self, ProjectDatabase},
    host::Host,
};

const END: &[u8] = b"podnest-end";
pub(super) const PIECE: usize = 64 * 1024;
/// `about` names every database and account of the server.
const LONGEST_LINE: u64 = 16 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(180);
const ASK_EVERY: Duration = Duration::from_millis(500);
/// For one question that a healthy container answers at once.
const ANSWER: Duration = Duration::from_secs(30);
/// An environment variable holds at most 128 KB.
const LONGEST_ABOUT: usize = 120 * 1024;
const LONGEST_REASON: usize = 2000;
const STOP: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, Deserialize)]
struct Contents {
    podnest_database: u32,
    engine: String,
    /// Its name in the Compose file.
    part: String,
    /// What the database said about itself. See `Inside::look`.
    about: String,
}

impl Contents {
    async fn read(data: BoxRead) -> Result<(Self, Inside, BoxRead)> {
        let wrong = || Error::conflict("This backup does not hold a database of a project.");
        let mut data = BufReader::with_capacity(PIECE, data);
        let mut line = Vec::new();
        (&mut data).take(LONGEST_LINE).read_until(b'\n', &mut line).await?;
        let contents: Self = serde_json::from_slice(&line).map_err(|_| wrong())?;
        let kind = Inside::parse(&contents.engine).filter(|_| contents.podnest_database == 1);
        Ok((contents, kind.ok_or_else(wrong)?, Box::pin(data)))
    }
}

/// Runs a command to its end, and returns what it printed.
async fn ask(host: &dyn Host, container: &str, command: &ContainerCommand) -> Result<String> {
    let out = host.exec_with(container, command).await?;
    if out.exit_code != 0 {
        let end = out.err.len().saturating_sub(LONGEST_REASON);
        let reason = String::from_utf8_lossy(&out.err[end..]).trim().to_owned();
        let reason = if reason.is_empty() { "It gave no reason.".to_owned() } else { reason };
        return Err(Error::conflict(reason));
    }
    Ok(String::from_utf8_lossy(&out.out).into_owned())
}

/// A copy of everything in the database of this container. It must be read to the end.
async fn copy_of(
    host: Arc<dyn Host>,
    kind: Inside,
    container: String,
    part: String,
) -> Result<BoxRead> {
    let about = ask(&*host, &container, &kind.look()).await?.trim_end().to_owned();
    if about.len() > LONGEST_ABOUT {
        return Err(Error::conflict(
            "This server holds too many databases and accounts to copy them this way.",
        ));
    }
    written(host, kind, container, part, about)
}

/// The same for what `about` says. The container must hold that.
fn written(
    host: Arc<dyn Host>,
    kind: Inside,
    container: String,
    part: String,
    about: String,
) -> Result<BoxRead> {
    let parts = kind.parts(&about)?;
    let engine = kind.id().to_owned();
    let contents = Contents { podnest_database: 1, engine, part, about: about.clone() };
    let mut line = serde_json::to_vec(&contents).internal()?;
    line.push(b'\n');
    let parts = stream::iter(parts).then(move |part| {
        let (host, container) = (host.clone(), container.clone());
        let command = kind.dump(&about, &part);
        async move {
            // It fails at its end if the program did.
            let data = host.exec_stream_with(&container, &command, None).await;
            let data = data.map_err(|error| io::Error::other(error.public_message()))?;
            let pieces = ReaderStream::with_capacity(data, PIECE)
                .try_filter(|piece| std::future::ready(!piece.is_empty()))
                .map_ok(|piece| {
                    let mut all = BytesMut::with_capacity(piece.len() + 4);
                    all.put_u32(piece.len().try_into().unwrap_or(u32::MAX));
                    all.extend_from_slice(&piece);
                    all.freeze()
                });
            let end = stream::iter([Ok(Bytes::from_static(&[0; 4]))]);
            Ok::<_, io::Error>(pieces.chain(end))
        }
    });
    let all = stream::iter([Ok(Bytes::from(line))])
        .chain(parts.try_flatten())
        .chain(stream::iter([Ok(Bytes::from_static(END))]));
    Ok(Box::pin(StreamReader::new(Box::pin(all))))
}

/// An empty database that reads a file of somebody, for one in a project that runs.
pub(super) struct Reader {
    pub host: Arc<dyn Host>,
    pub trial: Trial,
    /// Of the real one, but only the database that the file is for. So its owner, its rights and its
    /// settings stay as they are.
    about: String,
    database: String,
    part: String,
}

impl Reader {
    pub async fn import(&self, data: BoxRead) -> Result<BoxRead> {
        let (host, container) = (&*self.host, &self.trial.spec.name);
        ask(host, container, &self.trial.kind.prepare(&self.about)).await?;
        let command = self.trial.kind.import(&self.about, &self.database);
        host.exec_stream_with(container, &command, Some(data)).await
    }

    pub fn dump(&self) -> Result<BoxRead> {
        let (host, kind) = (self.host.clone(), self.trial.kind);
        let (container, part) = (self.trial.spec.name.clone(), self.part.clone());
        written(host, kind, container, part, self.about.clone())
    }
}

/// The rest of a backup, one part after the other.
pub(super) struct Pieces {
    data: BoxRead,
    /// Whether the part that is read now is at its end.
    ended: bool,
}

/// The names of the databases in a backup, and their data.
pub(super) async fn opened(data: BoxRead) -> Result<(Inside, Vec<String>, Pieces)> {
    let (contents, kind, data) = Contents::read(data).await?;
    Ok((kind, kind.parts(&contents.about)?, Pieces { data, ended: false }))
}

impl Pieces {
    pub fn next_part(&mut self) {
        self.ended = false;
    }

    /// After the last part. Fails if the backup is not whole.
    pub async fn end(&mut self) -> Result<()> {
        let mut end = Vec::new();
        self.data.read_to_end(&mut end).await?;
        if end != END {
            return Err(Error::conflict("The backup is not complete."));
        }
        Ok(())
    }

    /// Nothing at the end of the part.
    pub async fn next(&mut self) -> io::Result<Option<Bytes>> {
        if self.ended {
            return Ok(None);
        }
        let length = self.data.read_u32().await? as usize;
        if length == 0 {
            self.ended = true;
            return Ok(None);
        }
        if length > PIECE {
            return Err(io::Error::other("The backup is damaged."));
        }
        let mut piece = vec![0; length];
        self.data.read_exact(&mut piece).await?;
        Ok(Some(piece.into()))
    }
}

/// One part, as the program wants it that loads it. It ends where the part does.
fn part_of(pieces: Arc<Mutex<Pieces>>) -> BoxRead {
    let pieces = stream::try_unfold(pieces, async |pieces| {
        let piece = pieces.lock().await.next().await?;
        Ok::<_, io::Error>(piece.map(|piece| (piece, pieces)))
    });
    Box::pin(StreamReader::new(Box::pin(pieces)))
}

/// Puts a copy in place of what the database of this container holds, and checks that all of it can
/// be read. `is_empty` is only for a check.
async fn load(
    host: &dyn Host,
    kind: Inside,
    container: &str,
    data: BoxRead,
    is_empty: bool,
    limits: Limits,
) -> std::result::Result<(), NotLoaded> {
    let moved = Arc::new(AtomicU64::new(0));
    let work = fill(host, kind, container, counted(data, moved.clone()), is_empty);
    match limits.watch(host, container, &moved, work).await {
        Ok(loaded) => Ok(loaded?),
        Err(Overdue { error, still }) => {
            let error = match still {
                true => Error::conflict(format!("{} {LOCKED}", error.public_message())),
                false => error,
            };
            Err(NotLoaded { error, overdue: true })
        }
    }
}

async fn fill(
    host: &dyn Host,
    kind: Inside,
    container: &str,
    data: BoxRead,
    is_empty: bool,
) -> Result<()> {
    let (contents, holds, data) = Contents::read(data).await?;
    if holds != kind {
        let error = format!("This backup holds {}, and not {}.", holds.name(), kind.name());
        return Err(Error::conflict(error));
    }
    let about = &*contents.about;
    let parts = kind.parts(about)?;
    let begin = if is_empty { kind.prepare(about) } else { kind.begin(about) };
    ask(host, container, &begin).await?;
    let pieces = Arc::new(Mutex::new(Pieces { data, ended: false }));
    for (number, part) in parts.iter().enumerate() {
        pieces.lock().await.next_part();
        let command = kind.load(about, number, part);
        let data = part_of(pieces.clone());
        let mut output = host.exec_stream_with(container, &command, Some(data)).await?;
        let loaded = copy(&mut output, &mut sink()).await;
        loaded.map_err(|error| Error::conflict(error.to_string()))?;
        // The program may know its end before the data is at its own.
        let mut pieces = pieces.lock().await;
        while pieces.next().await?.is_some() {}
    }
    pieces.lock().await.end().await?;
    ask(host, container, &kind.finish(about)).await?;
    ask(host, container, &kind.check(about)).await.map_err(|error| {
        let reason = error.public_message();
        Error::conflict(format!("The data cannot be read afterwards: {reason}"))
    })?;
    Ok(())
}

/// Whether a command works, and soon.
async fn answers(host: &dyn Host, container: &str, command: &ContainerCommand) -> bool {
    let out = timeout(ANSWER, host.exec_with(container, command)).await;
    out.is_ok_and(|out| out.is_ok_and(|out| out.exit_code == 0))
}

/// Waits until the database answers.
async fn wait(host: &dyn Host, kind: Inside, container: &str) -> Result<()> {
    let start = Instant::now();
    // It may be between two starts, so an error here only means "not yet".
    while !answers(host, container, &kind.ready()).await {
        if start.elapsed() >= PATIENCE {
            return Err(Error::conflict("The database does not answer."));
        }
        sleep(ASK_EVERY).await;
    }
    Ok(())
}

/// A database inside a project that runs.
pub(super) struct InProject {
    pub host: Arc<dyn Host>,
    database: ProjectDatabase,
    part: String,
}

impl InProject {
    pub fn container(&self) -> &str {
        &self.database.container
    }

    pub async fn dump(&self) -> Result<BoxRead> {
        let container = self.database.container.clone();
        copy_of(self.host.clone(), self.database.kind, container, self.part.clone()).await
    }
}

impl Backups<'_> {
    /// Fails if it does not run.
    pub(super) async fn in_project(
        &self,
        service: &services::Model,
        part: &str,
    ) -> Result<InProject> {
        let database = compose::database(self.engine, &service.id, part).await?;
        let host = self.engine.host(&service.server_id).await?;
        let state = host.state(&database.container).await?;
        if state.is_none_or(|state| !state.running) {
            return Err(Error::conflict(format!("The database {part} does not run.")));
        }
        Ok(InProject { host, database, part: part.to_owned() })
    }

    /// Whether a backup fits this database at all, before anything changes.
    pub(super) async fn fits_part(&self, backup_id: &str, into: &InProject) -> Result<()> {
        let (_, holds, _) = Contents::read(self.read(backup_id).await?).await?;
        let kind = into.database.kind;
        if holds == kind {
            return Ok(());
        }
        let (holds, kind) = (holds.name(), kind.name());
        Err(Error::conflict(format!("This backup holds {holds}, and {} is {kind}.", into.part)))
    }

    /// Puts the data of a backup into a database of a project. The other services go on.
    pub(super) async fn load_part(
        &self,
        service: &services::Model,
        part: &str,
        data: BoxRead,
    ) -> Result<()> {
        // A deploy or repair must not replace the container meanwhile.
        let _lock = compose::lock_soon(&service.id).await?;
        let into = self.in_project(service, part).await?;
        let InProject { host, database, .. } = &into;
        let (kind, container) = (database.kind, &*database.container);
        let restart = async || {
            host.stop(container, STOP).await?;
            compose::bring_back(self.engine, &service.id).await;
            wait(&**host, kind, container).await
        };
        // A crash of engine does not end what it started in the container. It would go on beside
        // this one, and mix two copies.
        if !answers(&**host, container, &kind.is_free()).await {
            restart().await?;
        }
        let loaded = load(&**host, kind, container, data, false, self.limits).await;
        let Err(NotLoaded { error, overdue }) = loaded else { return Ok(()) };
        if overdue {
            // The command may still wait there, and would go on in the middle of what comes next.
            restart().await?;
        }
        Err(error)
    }
}

impl Backups<'_> {
    /// `database` is where the file goes, if the server holds several.
    pub(super) async fn reader(
        &self,
        service: &services::Model,
        part: &str,
        database: Option<&str>,
    ) -> Result<Reader> {
        let InProject { host, database: real, .. } = self.in_project(service, part).await?;
        let (kind, container) = (real.kind, &*real.container);
        let about = ask(&*host, container, &kind.look()).await?.trim_end().to_owned();
        let main = ask(&*host, container, &kind.main()).await?;
        let mut main = main.lines();
        let admin = main.next().unwrap_or_default();
        let database = match (database, &*kind.names(&about)) {
            (Some(database), _) => database.to_owned(),
            (None, [one]) => one.clone(),
            (None, []) => match main.next().filter(|name| !name.is_empty()) {
                Some(name) => name.to_owned(),
                None => {
                    return Err(Error::conflict(format!(
                        "The server {part} holds no database yet. Say how the one from the file is called."
                    )));
                }
            },
            (None, several) => {
                return Err(Error::conflict(format!(
                    "The server {part} holds several databases: {}. Say which one the file is for.",
                    several.join(", ")
                )));
            }
        };
        let about = kind.only(&about, &database, admin)?;
        let mut trial = Trial::find(self.engine, service, part).await?;
        trial.spec.env = kind.empty_of(&new_id("pw").into(), admin);
        Ok(Reader { host, trial, about, database, part: part.to_owned() })
    }
}

/// The database of a check. It starts empty, from the same image.
pub(super) struct Trial {
    pub kind: Inside,
    pub spec: ContainerSpec,
}

impl Trial {
    pub async fn find(engine: &Engine, service: &services::Model, part: &str) -> Result<Self> {
        let ProjectDatabase { kind, mut empty, .. } =
            compose::database(engine, &service.id, part).await?;
        // Nobody needs to know it. The settings of the project never get here, only its `command`.
        empty.env = kind.empty(&new_id("pw").into());
        Ok(Self { kind, spec: empty })
    }

    pub async fn load(
        &self,
        host: &dyn Host,
        data: BoxRead,
        limits: Limits,
    ) -> std::result::Result<(), NotLoaded> {
        load(host, self.kind, &self.spec.name, data, true, limits).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(data: &[u8]) -> Arc<Mutex<Pieces>> {
        let data = Box::pin(io::Cursor::new(data.to_vec()));
        Arc::new(Mutex::new(Pieces { data, ended: false }))
    }

    #[tokio::test]
    async fn a_part_ends_where_it_should() {
        let all = pieces(b"\0\0\0\x02ab\0\0\0\x01c\0\0\0\0\0\0\0\x01d\0\0\0\0podnest-end");
        for wanted in ["abc", "d"] {
            all.lock().await.ended = false;
            let mut text = String::new();
            part_of(all.clone()).read_to_string(&mut text).await.unwrap();
            assert_eq!(text, wanted);
        }
        let mut end = Vec::new();
        all.lock().await.data.read_to_end(&mut end).await.unwrap();
        assert_eq!(end, END);
    }

    #[tokio::test]
    async fn a_part_that_is_cut_off_or_damaged_is_an_error() {
        for data in [&b"\0\0\0\x02a"[..], b"\0\0\0\x01a", b"\0\0", b"\xff\0\0\0aaa"] {
            let mut text = Vec::new();
            assert!(part_of(pieces(data)).read_to_end(&mut text).await.is_err(), "{data:?}");
        }
    }

    #[tokio::test]
    async fn another_kind_of_backup_is_refused() {
        for text in ["PGDMP", "{\"podnest_volumes\":1,\"volumes\":[]}\nx", "", "{}\n"] {
            let data = Box::pin(io::Cursor::new(text.as_bytes().to_vec()));
            let error = Contents::read(data).await.map(drop).unwrap_err().public_message();
            assert_eq!(error, "This backup does not hold a database of a project.");
        }
    }
}
