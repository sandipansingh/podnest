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
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::TryStreamExt;
use podnest_core::{ContainerCommand, Error, Result};
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep},
};
use tokio_util::io::{ReaderStream, StreamReader};

use super::BoxRead;
use crate::host::Host;

/// Nothing moves if the container uses less than this share of one core. An idle database looks after
/// itself now and then.
const IDLE_PERCENT: u128 = 2;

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
    /// It did nothing, and was not just slow.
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
            () = nothing_moves(host, container, moved, self.still) => {
                let minutes = self.still.as_secs().div_ceil(60);
                let error = format!("Nothing moved for {minutes} minutes, so it was ended.");
                Err(Overdue { error: Error::conflict(error), still: true })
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

/// Returns when neither the data nor the container did anything between two looks.
async fn nothing_moves(host: &dyn Host, container: &str, moved: &AtomicU64, still: Duration) {
    let look = async || (Instant::now(), moved.load(Ordering::Relaxed), cpu(host, container).await);
    let mut before = look().await;
    loop {
        sleep(still).await;
        let now = look().await;
        eprintln!("PROBE {:?} {}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap(), format!("looks {:?} {:?} cpu {:?} {:?}", before.1, now.1, before.2, now.2));
        // Without both numbers nobody knows, and work is never ended on a guess. They start at
        // zero again when the container restarts.
        if let (Some(then), Some(cpu)) = (before.2, now.2)
            && let Some(worked) = cpu.checked_sub(then)
            && now.1 == before.1
            && u128::from(worked) * 100 < (now.0 - before.0).as_nanos() * IDLE_PERCENT
        {
            return;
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
