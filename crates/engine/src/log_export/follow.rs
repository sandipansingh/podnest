//! Reads one container's log and sends it to one target.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{Stream, StreamExt};
use podnest_actions::Cx;
use podnest_core::{Error, LogLine, Result};
use podnest_db::values::Sealed;
use podnest_integrations::log_sinks::LogSink;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout, timeout_at},
};

use super::lock;
use crate::{
    deploy::DEPLOY,
    hide::{Hidden, of_container},
    host::Host,
};

/// One batch. A line is at most 256 KB, so a batch takes less than 1 MB.
const MOST_LINES: usize = 1000;
const MOST_BYTES: usize = 512 * 1024;
/// Batches of one target that are in memory at the same time, however many apps it has.
const AT_ONCE: u32 = 4;
/// Batches of all targets together, so 16 MB at most.
pub const ALL_AT_ONCE: usize = 16;
/// Targets that never answer must not hold the room of the others for long.
const LONGEST_SEND: Duration = Duration::from_secs(15);

/// How far a log was sent: up to this time, and this many lines of that very millisecond.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Position {
    pub at_ms: i64,
    pub lines: u32,
}

impl Position {
    fn pass(&mut self, line: &LogLine) {
        if line.at_ms > self.at_ms {
            *self = Self { at_ms: line.at_ms, lines: 1 };
        } else if line.at_ms == self.at_ms {
            self.lines += 1;
        }
    }
}

/// An open connection.
pub struct Sink {
    open: Box<dyn LogSink>,
    /// What it was opened with.
    pub settings: Sealed,
    room: Semaphore,
}

impl Sink {
    pub fn new(open: Box<dyn LogSink>, settings: Sealed) -> Self {
        Self { open, settings, room: Semaphore::new(AT_ONCE as usize) }
    }
}

pub struct Follow {
    pub cx: Cx,
    pub host: Arc<dyn Host>,
    pub container: String,
    /// They say whose secrets its log may hold.
    pub labels: BTreeMap<String, String>,
    /// The app's name. The container's means nothing to a person.
    pub source: String,
    pub sink: Arc<Sink>,
    pub at: Arc<Mutex<Position>>,
    pub gather: Duration,
    /// Shared by all targets.
    pub room: Arc<Semaphore>,
    /// The target failed last time, so only one batch at a time tries it.
    pub careful: bool,
}

/// Why it stopped.
pub enum End {
    /// The container stopped, and all of its lines were sent.
    Read,
    Unreadable(Error),
    /// The lines were not sent: the target did not take them, or nobody knows which secrets to
    /// hide in them. They are not kept, so the next try reads them again.
    Refused {
        error: Error,
        after: Position,
        lines: usize,
    },
}

impl Follow {
    pub async fn run(mut self) -> End {
        let mut at = *lock(&self.at);
        let log = match self.host.logs(&self.container, at.at_ms, true).await {
            Ok(log) => log,
            Err(error) => return End::Unreadable(error),
        };
        let (start, mut sent) = (at.at_ms, at.lines);
        let log = log.filter(move |line| {
            let known = sent > 0 && line.as_ref().is_ok_and(|line| line.at_ms == start);
            if known {
                sent -= 1;
            }
            std::future::ready(!known)
        });
        let mut log = log.fuse();
        let mut hidden: Vec<Hidden> = Vec::new();
        loop {
            let first = match log.next().await {
                Some(Ok(line)) => line,
                Some(Err(error)) => return End::Unreadable(error),
                None => return End::Read,
            };
            // The target's own room comes first, so whoever waits for it takes nothing from others.
            let share = if self.careful { AT_ONCE } else { 1 };
            let Ok(_own) = self.sink.room.acquire_many(share).await else { return End::Read };
            let Ok(_shared) = self.room.acquire().await else { return End::Read };
            let (mut lines, broke) = gather(first, &mut log, self.gather).await;
            let count = lines.len();
            lines.iter().for_each(|line| at.pass(line));
            let refused = |error| End::Refused { error, after: at, lines: count };
            // Asked after the lines were read. So a password that is new in them is known here.
            if hidden.is_empty() || !self.labels.contains_key(DEPLOY) {
                match of_container(&self.cx, &self.labels).await {
                    // The one before stays too, because lines can be older than a change.
                    Ok(now) => hidden = hidden.pop().into_iter().chain([now]).collect(),
                    Err(error) => return refused(error),
                }
            }
            for line in &mut lines {
                line.source.clone_from(&self.source);
                for hidden in &hidden {
                    line.text = hidden.hide(&line.text);
                }
            }
            let late = || Error::conflict("It did not answer in time.");
            let answer = timeout(LONGEST_SEND, self.sink.open.send(&lines)).await;
            if let Err(error) = answer.unwrap_or_else(|_| Err(late())) {
                return refused(error);
            }
            *lock(&self.at) = at;
            self.careful = false;
            if let Some(error) = broke {
                return End::Unreadable(error);
            }
        }
    }
}

/// Adds the lines that come within `time`, up to the limits. Also says if the log broke off.
async fn gather(
    first: LogLine,
    log: &mut (impl Stream<Item = Result<LogLine>> + Unpin),
    time: Duration,
) -> (Vec<LogLine>, Option<Error>) {
    let end = Instant::now() + time;
    let mut bytes = first.text.len();
    let mut lines = vec![first];
    while lines.len() < MOST_LINES && bytes < MOST_BYTES {
        match timeout_at(end, log.next()).await {
            Ok(Some(Ok(line))) => {
                bytes += line.text.len();
                lines.push(line);
            }
            Ok(Some(Err(error))) => return (lines, Some(error)),
            // The next read says that it ended.
            Ok(None) | Err(_) => break,
        }
    }
    (lines, None)
}

#[cfg(test)]
mod tests {
    use futures_util::stream;
    use podnest_core::Stream as Kind;

    use super::*;

    fn line(at_ms: i64, text: String) -> LogLine {
        LogLine { at_ms, source: "dep_1".into(), stream: Kind::Out, text }
    }

    async fn batch(size: usize) -> Vec<LogLine> {
        let mut endless = stream::repeat_with(|| Ok(line(1, "x".repeat(size))));
        gather(line(1, String::new()), &mut endless, Duration::from_secs(60)).await.0
    }

    #[tokio::test]
    async fn an_app_that_never_stops_writing_does_not_fill_the_memory() {
        assert_eq!(batch(1).await.len(), MOST_LINES);
        let bytes: usize = batch(256 * 1024).await.iter().map(|line| line.text.len()).sum();
        assert!(bytes <= MOST_BYTES + 256 * 1024, "{bytes}");
    }

    #[test]
    fn a_position_counts_the_lines_of_one_moment() {
        let mut at = Position { at_ms: 5, lines: 0 };
        for time in [5, 5, 7, 6, 7] {
            at.pass(&line(time, String::new()));
        }
        assert_eq!(at, Position { at_ms: 7, lines: 2 });
    }
}
