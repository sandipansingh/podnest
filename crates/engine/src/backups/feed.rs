//! Moves the data of a backup into or out of a container, and ends when nothing moves any more.
//!
//! How long that takes says little: a large database needs hours, and builds its indexes long after
//! the last byte has arrived. But then its container works. One that waits for a lock that an app
//! holds, or for an end of the data that Docker lost, does nothing at all.
//!
//! All teams share the few places for this work on a server, so there is a limit for the whole time
//! too.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_core::{ContainerCommand, Error, Result};
use tokio::{
    io::{AsyncRead, ReadBuf, copy, sink},
    time::{Instant, sleep},
};
use tokio_util::io::{ReaderStream, StreamReader};

use super::BoxRead;
use crate::host::Host;

/// Nothing moves if the container uses less than this share of one core. An idle database looks after
/// itself now and then.
const IDLE_PERCENT: u128 = 2;

/// The count of `counted_to_end` after the last byte.
const ALL: u64 = u64::MAX;
/// Once everything was read, only the place for backups works. Some need half an hour to put a large
/// file together, and nobody sees that from here, so that many times as long may pass.
const LOOKS_AT_THE_END: u32 = 3;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// How long nothing may move.
    pub still: Duration,
    pub longest: Duration,
}

/// Work that was ended. A command may still wait in the container, so whoever goes on with the
/// container must restart it first.
pub(super) struct Overdue {
    pub error: Error,
    /// The container did nothing, and it was not just slow or waiting for the place for backups.
    pub still: bool,
}

impl Limits {
    pub fn too_long(&self) -> Error {
        let hours = self.longest.as_secs().div_ceil(3600);
        Error::conflict(format!("It took more than {hours} hours, so it was ended."))
    }

    /// Does work with a container. `moved` counts the bytes of it.
    pub async fn watch<T>(
        &self,
        host: &dyn Host,
        container: &str,
        moved: &AtomicU64,
        work: impl Future<Output = T>,
    ) -> Result<T, Overdue> {
        tokio::select! {
            done = work => Ok(done),
            looks = nothing_moves(host, container, moved, self.still) => {
                let minutes = (self.still * looks).as_secs().div_ceil(60);
                let error = format!("Nothing moved for {minutes} minutes, so it was ended.");
                let still = moved.load(Ordering::Relaxed) != ALL;
                Err(Overdue { error: Error::conflict(error), still })
            }
            () = sleep(self.longest) => Err(Overdue { error: self.too_long(), still: false }),
        }
    }
}

pub(super) enum Fed {
    Done,
    /// The command failed, or the data broke off.
    Failed(io::Error),
    Overdue(Error),
}

pub(super) async fn feed(
    host: &dyn Host,
    container: &str,
    command: &ContainerCommand,
    data: BoxRead,
    limits: Limits,
) -> Result<Fed> {
    let moved = Arc::new(AtomicU64::new(0));
    let mut output =
        host.exec_stream_with(container, command, Some(counted(data, moved.clone()))).await?;
    let mut nowhere = sink();
    let work = copy(&mut output, &mut nowhere);
    Ok(match limits.watch(host, container, &moved, work).await {
        Ok(ended) => ended.map_or_else(Fed::Failed, |_| Fed::Done),
        Err(overdue) => Fed::Overdue(overdue.error),
    })
}

pub(super) fn counted(data: BoxRead, moved: Arc<AtomicU64>) -> BoxRead {
    let data = ReaderStream::with_capacity(data, 64 * 1024).inspect_ok(move |bytes| {
        moved.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    });
    Box::pin(StreamReader::new(data))
}

/// Like `counted`, for data that goes into a place for backups. It notes when all was read.
pub(super) fn counted_to_end(data: BoxRead, moved: Arc<AtomicU64>) -> BoxRead {
    let end = stream::once({
        let moved = moved.clone();
        async move {
            moved.store(ALL, Ordering::Relaxed);
            Ok(Bytes::new())
        }
    });
    let data = ReaderStream::with_capacity(counted(data, moved), 64 * 1024);
    Box::pin(StreamReader::new(data.chain(end)))
}

/// Lets go of the data when it is dropped, whoever still holds its reader.
pub(super) struct Held(Arc<Mutex<Option<BoxRead>>>);

impl Drop for Held {
    fn drop(&mut self) {
        let data = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(data);
    }
}

struct Loose(Arc<Mutex<Option<BoxRead>>>);

impl AsyncRead for Loose {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(data) => data.as_mut().poll_read(cx, buffer),
            // Never like an end, or half a file would look like a whole one.
            None => Poll::Ready(Err(io::Error::other("The work with this data was ended."))),
        }
    }
}

/// The connection to a place that does not answer can keep its reader for minutes after the work
/// was ended. Docker does not remove a container while somebody may still read from it, and an app
/// waits for that.
pub(super) fn held(data: BoxRead) -> (BoxRead, Held) {
    let data = Arc::new(Mutex::new(Some(data)));
    (Box::pin(Loose(data.clone())), Held(data))
}

/// Returns when neither the data nor the container did anything between two looks, or between more
/// of them at the end. Says how many.
async fn nothing_moves(
    host: &dyn Host,
    container: &str,
    moved: &AtomicU64,
    still: Duration,
) -> u32 {
    let look = async || (Instant::now(), moved.load(Ordering::Relaxed), cpu(host, container).await);
    let mut before = look().await;
    let mut looks = 0;
    loop {
        sleep(still).await;
        let now = look().await;
        // Without both numbers nobody knows, and work is never ended on a guess. They start at
        // zero again when the container restarts.
        if let (Some(then), Some(cpu)) = (before.2, now.2)
            && let Some(worked) = cpu.checked_sub(then)
            && now.1 == before.1
            && u128::from(worked) * 100 < (now.0 - before.0).as_nanos() * IDLE_PERCENT
        {
            looks += 1;
            if now.1 != ALL || looks == LOOKS_AT_THE_END {
                return looks;
            }
        } else {
            looks = 0;
        }
        before = now;
    }
}

async fn cpu(host: &dyn Host, container: &str) -> Option<u64> {
    let all = host.usage().await.ok()?;
    all.into_iter()
        .find(|one| one.name == container || one.id == container)
        .map(|one| one.cpu_total_ns)
}
