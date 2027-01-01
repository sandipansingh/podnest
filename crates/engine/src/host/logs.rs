//! Turns what Docker sends into log lines.

use std::{collections::VecDeque, time::Duration};

use futures_util::TryStreamExt;
use podnest_core::{LogLine, Result, Stream};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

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
    let mut last = VecDeque::new();
    let read = async {
        let lines = host.last_logs(id, count.try_into().unwrap_or(u32::MAX)).await?;
        keep_newest(lines, count, &mut last).await
    };
    if !matches!(tokio::time::timeout(PATIENCE, read).await, Ok(Ok(()))) {
        tracing::debug!("the last lines of {id} could not be read to their end");
    }
    last.into()
}

async fn keep_newest(
    mut lines: impl futures_util::Stream<Item = Result<LogLine>> + Unpin,
    count: usize,
    last: &mut VecDeque<LogLine>,
) -> Result<()> {
    let mut size = 0;
    while let Some(line) = lines.try_next().await? {
        size += size_of(&line);
        last.push_back(line);
        while last.len() > count || size > MOST_KEPT {
            let Some(gone) = last.pop_front() else { break };
            size -= size_of(&gone);
        }
    }
    Ok(())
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
        let time = std::str::from_utf8(&message[..end]).ok()?;
        let time = OffsetDateTime::parse(time, &Rfc3339).ok()?;
        Some(((time.unix_timestamp_nanos() / 1_000_000) as i64, &message[end + 1..]))
    });
    parsed.unwrap_or((0, message))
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
        let texts = |last: VecDeque<LogLine>| -> Vec<String> {
            last.into_iter().map(|line| line.text).collect()
        };
        let mut last = VecDeque::new();
        let lines = futures_util::stream::iter((0..1000).map(|text| Ok(line(text))));
        keep_newest(lines, 3, &mut last).await.unwrap();
        assert_eq!(texts(last), ["997", "998", "999"]);

        // It breaks off, and what came until then still helps.
        let mut last = VecDeque::new();
        let broken = [Ok(line(1)), Err(podnest_core::Error::conflict("gone"))];
        assert!(keep_newest(futures_util::stream::iter(broken), 3, &mut last).await.is_err());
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
        let mut last = VecDeque::new();
        let lines = futures_util::stream::iter((0..fit + 9).map(|text| Ok(line(text))));
        keep_newest(lines, 40_000, &mut last).await.unwrap();
        assert_eq!(times(&Vec::from(last)), (fit, Some(fit as i64 + 8)));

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
