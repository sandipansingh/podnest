//! Turns what Docker sends into log lines.

use std::{
    collections::VecDeque,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Duration,
};

use futures_util::TryStreamExt;
use podnest_core::{LogLine, Result, Stream};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::{Instant, timeout, timeout_at};

use super::Host;

/// A longer line is cut into pieces, so that one app cannot fill engine's memory.
const LONGEST_LINE: usize = 256 * 1024;

/// What the newest lines of a log may have together in memory, in bytes.
const MOST_KEPT: usize = 16 * 1024 * 1024;

/// How long the last lines may take. They only help to explain something.
const PATIENCE: Duration = Duration::from_secs(5);

/// The newest lines of a container, oldest first, and fewer if they are very long. If reading them
/// fails or takes too long, those that came until then. The server may be another one, so it is not
/// trusted to send only so many.
pub(crate) async fn newest_lines(host: &dyn Host, id: &str, count: usize) -> Vec<LogLine> {
    let room = Room::new(1);
    let mut last = Newest::new(&room);
    if !matches!(timeout(PATIENCE, last.read(host, id, count)).await, Ok(Ok(()))) {
        tracing::debug!("the last lines of {id} could not be read to their end");
    }
    last.take()
}

/// As `newest_lines`, for more of them. Docker sends the oldest first, so a server that is too slow
/// for all would send everything but the newest. So it is asked for few, and then for more as long
/// as there is time.
pub(crate) async fn many_newest_lines(
    host: &dyn Host,
    id: &str,
    count: usize,
    until: Instant,
    room: &Room,
) -> Vec<LogLine> {
    let mut best = Newest::new(room);
    let steps = [1000, 10_000].into_iter().filter(|step| *step < count).chain([count]);
    for step in steps {
        let mut next = Newest::new(room);
        let done = matches!(timeout_at(until, next.read(host, id, step)).await, Ok(Ok(())));
        // There are no more, or no more have room.
        let more = next.lines.len() > best.lines.len();
        let all = !more || next.is_cut;
        if (done && more) || best.lines.is_empty() {
            best = next;
        }
        if !done || all {
            break;
        }
    }
    best.take()
}

/// What the logs that are read at the same time may have together in memory. One that writes much
/// may use what the others leave, but each can always have its share. So it is at most twice
/// `MOST_KEPT`.
pub(crate) struct Room {
    used: AtomicUsize,
    share: usize,
}

impl Room {
    pub(crate) fn new(logs: usize) -> Self {
        Self { used: AtomicUsize::new(0), share: MOST_KEPT / logs.max(1) }
    }
}

struct Newest<'r> {
    lines: VecDeque<LogLine>,
    size: usize,
    room: &'r Room,
    /// Older ones had no room.
    is_cut: bool,
}

impl<'r> Newest<'r> {
    fn new(room: &'r Room) -> Self {
        Self { lines: VecDeque::new(), size: 0, room, is_cut: false }
    }

    async fn read(&mut self, host: &dyn Host, id: &str, count: usize) -> Result<()> {
        let lines = host.last_logs(id, count.try_into().unwrap_or(u32::MAX)).await?;
        self.keep(lines, count).await
    }

    async fn keep(
        &mut self,
        mut lines: impl futures_util::Stream<Item = Result<LogLine>> + Unpin,
        count: usize,
    ) -> Result<()> {
        while let Some(line) = lines.try_next().await? {
            self.add(&line);
            self.lines.push_back(line);
            loop {
                let too_big =
                    self.size > self.room.share && self.room.used.load(Relaxed) > MOST_KEPT;
                if self.lines.len() <= count && !too_big {
                    break;
                }
                let Some(gone) = self.lines.pop_front() else { break };
                self.is_cut |= too_big;
                self.size -= size_of(&gone);
                self.room.used.fetch_sub(size_of(&gone), Relaxed);
            }
        }
        Ok(())
    }

    fn add(&mut self, line: &LogLine) {
        self.size += size_of(line);
        self.room.used.fetch_add(size_of(line), Relaxed);
    }

    /// They still count until all logs are read, because they stay in memory.
    fn take(mut self) -> Vec<LogLine> {
        self.size = 0;
        std::mem::take(&mut self.lines).into()
    }
}

impl Drop for Newest<'_> {
    fn drop(&mut self) {
        self.room.used.fetch_sub(self.size, Relaxed);
    }
}

/// Drops the oldest lines of a sorted list, as `newest_lines` does.
pub(crate) fn drop_oldest(lines: &mut Vec<LogLine>, count: usize) {
    let mut size = 0;
    let kept = lines.iter().rev().take(count).take_while(|line| {
        size += size_of(line);
        size <= MOST_KEPT
    });
    let too_many = lines.len() - kept.count();
    lines.drain(..too_many);
}

fn size_of(line: &LogLine) -> usize {
    line.text.len() + line.source.len()
}

/// Docker cuts lines longer than 16 KB into parts, and sends the parts of both streams mixed.
pub struct Lines {
    source: String,
    since_ms: i64,
    out: Option<Part>,
    err: Option<Part>,
}

struct Part {
    at_ms: i64,
    text: Vec<u8>,
}

impl Lines {
    pub fn new(source: String, since_ms: i64) -> Self {
        Self { source, since_ms, out: None, err: None }
    }

    /// Takes one message, which starts with its time, and returns a line if one is complete.
    pub fn add(&mut self, stream: Stream, message: &[u8]) -> Option<LogLine> {
        let (time, text) = split_time(message);
        let waiting = if stream == Stream::Err { &mut self.err } else { &mut self.out };
        let mut part = waiting.take().unwrap_or_else(|| Part { at_ms: time, text: Vec::new() });
        part.text.extend_from_slice(text);
        if !part.text.ends_with(b"\n") && part.text.len() < LONGEST_LINE {
            *waiting = Some(part);
            return None;
        }
        self.finish(stream, part)
    }

    /// What is left when the log ends without a line break.
    pub fn end(&mut self) -> Vec<LogLine> {
        let rest = [(Stream::Out, self.out.take()), (Stream::Err, self.err.take())];
        let lines = rest.into_iter().filter_map(|(stream, part)| self.finish(stream, part?));
        let mut lines: Vec<LogLine> = lines.collect();
        lines.sort_by_key(|line| line.at_ms);
        lines
    }

    fn finish(&self, stream: Stream, part: Part) -> Option<LogLine> {
        // Docker can only be asked for whole seconds.
        if part.at_ms < self.since_ms {
            return None;
        }
        let text = part.text.strip_suffix(b"\n").unwrap_or(&part.text);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        Some(LogLine {
            at_ms: part.at_ms,
            source: self.source.clone(),
            stream,
            text: String::from_utf8_lossy(text).into_owned(),
        })
    }
}

fn split_time(message: &[u8]) -> (i64, &[u8]) {
    let parsed = message.iter().position(|byte| *byte == b' ').and_then(|end| {
        Some((to_ms(std::str::from_utf8(&message[..end]).ok()?)?, &message[end + 1..]))
    });
    parsed.unwrap_or((0, message))
}

/// A time as Docker writes it.
pub(super) fn to_ms(time: &str) -> Option<i64> {
    let time = OffsetDateTime::parse(time, &Rfc3339).ok()?;
    Some((time.unix_timestamp_nanos() / 1_000_000) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_newest_lines_are_kept() {
        let line = |text: usize| LogLine {
            at_ms: 0,
            source: String::new(),
            stream: Stream::Out,
            text: text.to_string(),
        };
        let texts = |last: Newest| -> Vec<String> {
            last.take().into_iter().map(|line| line.text).collect()
        };
        let room = Room::new(1);
        let mut last = Newest::new(&room);
        let lines = futures_util::stream::iter((0..1000).map(|text| Ok(line(text))));
        last.keep(lines, 3).await.unwrap();
        assert_eq!(texts(last), ["997", "998", "999"]);

        // It breaks off, and what came until then still helps.
        let room = Room::new(1);
        let mut last = Newest::new(&room);
        let broken = [Ok(line(1)), Err(podnest_core::Error::conflict("gone"))];
        assert!(last.keep(futures_util::stream::iter(broken), 3).await.is_err());
        assert_eq!(texts(last), ["1"]);
    }

    #[tokio::test]
    async fn very_long_lines_do_not_fill_the_memory() {
        let line = |text: usize| LogLine {
            at_ms: text as i64,
            source: String::new(),
            stream: Stream::Out,
            text: "x".repeat(LONGEST_LINE),
        };
        let fit = MOST_KEPT / LONGEST_LINE;
        let times = |lines: &[LogLine]| (lines.len(), lines.last().map(|line| line.at_ms));
        let room = Room::new(1);
        let mut last = Newest::new(&room);
        let lines = futures_util::stream::iter((0..fit + 9).map(|text| Ok(line(text))));
        last.keep(lines, 40_000).await.unwrap();
        assert_eq!(times(&last.take()), (fit, Some(fit as i64 + 8)));

        // One that is quiet leaves its room to the others, but always keeps its own share.
        let room = Room::new(2);
        let (mut quiet, mut busy, mut late) =
            (Newest::new(&room), Newest::new(&room), Newest::new(&room));
        let some = |count: usize| futures_util::stream::iter((0..count).map(|at| Ok(line(at))));
        quiet.keep(some(2), 40_000).await.unwrap();
        busy.keep(some(fit + 9), 40_000).await.unwrap();
        assert_eq!((quiet.lines.len(), busy.lines.len()), (2, fit - 2));
        late.keep(some(fit), 40_000).await.unwrap();
        assert_eq!(late.lines.len(), fit / 2);
        drop((quiet, busy, late));
        assert_eq!(room.used.load(Relaxed), 0);

        let mut lines: Vec<_> = (0..fit + 9).map(line).collect();
        drop_oldest(&mut lines, 40_000);
        assert_eq!(times(&lines), (fit, Some(fit as i64 + 8)));
        drop_oldest(&mut lines, 2);
        assert_eq!(times(&lines), (2, Some(fit as i64 + 8)));
        drop_oldest(&mut lines, 2);
        assert_eq!(lines.len(), 2);
    }

    const AT: &str = "2026-12-31T00:00:01.234567891Z ";
    const AT_MS: i64 = 1_798_675_201_234;

    fn message(text: &str) -> Vec<u8> {
        format!("{AT}{text}").into_bytes()
    }

    #[test]
    fn a_line_has_its_time_and_text() {
        let mut lines = Lines::new("shop".into(), 0);
        let line = lines.add(Stream::Err, &message("two words\r\n")).unwrap();
        assert_eq!((line.at_ms, line.text.as_str()), (AT_MS, "two words"));
        assert_eq!((line.source.as_str(), line.stream), ("shop", Stream::Err));
        assert_eq!(lines.add(Stream::Out, &message("\n")).unwrap().text, "");
        assert!(lines.end().is_empty());
    }

    #[test]
    fn parts_are_joined_per_stream() {
        let mut lines = Lines::new("shop".into(), 0);
        assert_eq!(lines.add(Stream::Out, &message("a")), None);
        assert_eq!(lines.add(Stream::Err, &message("x")), None);
        assert_eq!(lines.add(Stream::Out, &message("b\n")).unwrap().text, "ab");
        assert_eq!(lines.end()[0].text, "x");
    }

    #[test]
    fn a_line_without_an_end_does_not_fill_the_memory() {
        let mut lines = Lines::new("shop".into(), 0);
        let part = message(&"x".repeat(16 * 1024));
        let line = (0..16).find_map(|_| lines.add(Stream::Out, &part)).unwrap();
        assert_eq!(line.text.len(), LONGEST_LINE);
        assert!(lines.end().is_empty());
    }

    #[test]
    fn earlier_lines_of_the_same_second_are_left_out() {
        let mut lines = Lines::new("shop".into(), AT_MS + 1);
        assert_eq!(lines.add(Stream::Out, &message("old\n")), None);
        let mut lines = Lines::new("shop".into(), AT_MS);
        assert!(lines.add(Stream::Out, &message("new\n")).is_some());
    }
}
