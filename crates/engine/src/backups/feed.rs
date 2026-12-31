//! Gives the data of a backup to a command in a container, and ends when nothing moves any more.
//!
//! How long a restore takes says nothing: a large database needs hours, and builds its indexes long
//! after the last byte has arrived. But then its container works. One that waits for a lock that an
//! app holds, or for an end of the data that Docker lost, does nothing at all.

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

pub(super) enum Fed {
    Done,
    /// The command failed, or the data broke off.
    Failed(io::Error),
    /// Nothing moved for too long. The command may still wait in the container, so whoever goes on
    /// with the container must restart it first.
    Stuck(Error),
}

pub(super) async fn feed(
    host: &dyn Host,
    container: &str,
    command: &ContainerCommand,
    data: BoxRead,
    still_for: Duration,
) -> Result<Fed> {
    let moved = Arc::new(AtomicU64::new(0));
    let mut output =
        host.exec_stream_with(container, command, Some(count(data, moved.clone()))).await?;
    let mut nowhere = sink();
    Ok(tokio::select! {
        ended = copy(&mut output, &mut nowhere) => ended.map_or_else(Fed::Failed, |_| Fed::Done),
        () = nothing_moves(host, container, &moved, still_for) => {
            let minutes = still_for.as_secs().div_ceil(60);
            Fed::Stuck(Error::conflict(format!(
                "Nothing moved for {minutes} minutes, so it was ended."
            )))
        }
    })
}

fn count(data: BoxRead, moved: Arc<AtomicU64>) -> BoxRead {
    let data = ReaderStream::with_capacity(data, 64 * 1024).inspect_ok(move |bytes| {
        moved.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    });
    Box::pin(StreamReader::new(data))
}

/// Returns when neither the data nor the container did anything between two looks.
async fn nothing_moves(host: &dyn Host, container: &str, moved: &AtomicU64, still_for: Duration) {
    let look = async || (Instant::now(), moved.load(Ordering::Relaxed), cpu(host, container).await);
    let mut before = look().await;
    loop {
        sleep(still_for).await;
        let now = look().await;
        // Without both numbers nobody knows, and a restore is never ended on a guess. They start at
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
