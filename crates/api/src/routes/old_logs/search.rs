//! Reads the files with older logs from the newest line back. Only what is on the page is in
//! memory, however large the files are.

use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant},
};

use flate2::read::MultiGzDecoder;
use podnest_actions::areas::{
    deploys::Hidden,
    old_logs::{LONGEST_STATE, STATE, SavedLine, Segment, segments},
};
use podnest_core::{Error, Result, Stream};
use rustix::fs::OFlags;
use serde::Deserialize;

/// A line has 256 KB at most, but some characters take up to six in JSON.
const LONGEST_LINE: u64 = 2 * 1024 * 1024;

/// What one search may cost. After that, the person decides whether it goes on.
#[derive(Clone, Copy)]
pub struct Budget {
    /// Unpacked.
    pub bytes: u64,
    pub time: Duration,
    /// The texts of one page.
    pub page: usize,
}

impl Budget {
    pub const NORMAL: Self =
        Self { bytes: 64 * 1024 * 1024, time: Duration::from_secs(4), page: 1024 * 1024 };
}

#[derive(Default)]
pub struct Filter {
    /// In small letters.
    pub text: String,
    pub stream: Option<Stream>,
    pub source: Option<String>,
    pub deploy_id: Option<String>,
    pub from: i64,
    pub to: Option<i64>,
}

impl Filter {
    fn has_text(&self, text: &str) -> bool {
        self.text.is_empty() || text.to_lowercase().contains(&self.text)
    }

    /// The secrets are hidden once more, with those of today. A value that became a secret after
    /// it was logged is found here, and searching for it must find nothing.
    fn take(&self, mut line: SavedLine, hidden: &Hidden) -> Option<SavedLine> {
        let fits = line.at_ms >= self.from
            && self.to.is_none_or(|to| line.at_ms <= to)
            && self.stream.is_none_or(|stream| line.stream == stream)
            && self.source.as_ref().is_none_or(|source| line.source == *source)
            && (self.deploy_id.is_none() || line.deploy_id == self.deploy_id)
            && self.has_text(&line.text);
        if !fits {
            return None;
        }
        line.text = hidden.hide(&line.text);
        self.has_text(&line.text).then_some(line)
    }

    fn may_be_in(&self, segment: &Segment) -> bool {
        segment
            .times
            .is_none_or(|(from, to)| to >= self.from && self.to.is_none_or(|wanted| from <= wanted))
    }
}

/// Everything before this line of this file is still to be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    file: u64,
    line: u64,
}

impl Place {
    pub const NEWEST: Self = Self { file: u64::MAX, line: u64::MAX };

    pub fn read(text: &str) -> Option<Self> {
        let (file, line) = text.split_once('.')?;
        Some(Self { file: file.parse().ok()?, line: line.parse().ok()? })
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.file, self.line)
    }
}

pub struct Found {
    /// The newest first.
    pub lines: Vec<SavedLine>,
    /// Where to go on. Empty when everything was read.
    pub next: Option<Place>,
    /// The time of the oldest line that was looked at.
    pub searched_to: Option<i64>,
}

pub fn search(
    folder: &Path,
    filter: &Filter,
    hidden: &Hidden,
    before: Place,
    limit: usize,
    budget: Budget,
) -> Result<Found> {
    let start = Instant::now();
    let mut left = budget.bytes;
    let mut found = Found { lines: Vec::new(), next: None, searched_to: None };
    let mut size = 0;
    let files = segments(folder)?;
    for segment in files.iter().rev().filter(|segment| segment.number <= before.file) {
        if !filter.may_be_in(segment) {
            continue;
        }
        let before = if segment.number == before.file { before.line } else { u64::MAX };
        // At least one file each time, or it would never go on.
        if (left == 0 || start.elapsed() >= budget.time) && found.searched_to.is_some() {
            found.next = Some(Place { file: segment.number, line: before });
            break;
        }
        let room =
            Room { lines: limit - found.lines.len(), bytes: budget.page.saturating_sub(size) };
        let part = match read(segment, filter, hidden, before, room) {
            Ok(part) => part,
            // It was deleted just now, because it is too old or there was no more room.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        left = left.saturating_sub(part.read);
        size += part.size;
        let oldest = part.oldest.into_iter().chain(found.searched_to).min();
        found.lines.extend(part.lines.into_iter().rev().map(|(_, line)| line));
        if let Some(line) = part.more_before {
            found.next = Some(Place { file: segment.number, line });
            found.searched_to = found.lines.last().map(|line| line.at_ms);
            break;
        }
        found.searched_to = oldest;
        if found.lines.len() >= limit || size >= budget.page {
            let older = files.iter().rev().find(|file| file.number < segment.number);
            found.next = older.map(|file| Place { file: file.number, line: u64::MAX });
            break;
        }
    }
    // Lines of several containers were saved in batches.
    found.lines.sort_by_key(|line| std::cmp::Reverse(line.at_ms));
    Ok(found)
}

struct Room {
    lines: usize,
    bytes: usize,
}

#[derive(Default)]
struct Part {
    /// The last ones that fit, the oldest first, with their number in the file.
    lines: VecDeque<(u64, SavedLine)>,
    size: usize,
    /// How many bytes were read.
    read: u64,
    /// The time of the oldest line that was looked at.
    oldest: Option<i64>,
    /// There are more lines that fit, all before this one.
    more_before: Option<u64>,
}

/// How often everything was deleted here. While it is less than the setting says, `engine` still
/// has to do it, and nobody may see what is there.
pub fn clears(folder: &Path) -> io::Result<u64> {
    #[derive(Deserialize)]
    struct Clears {
        #[serde(default)]
        clears: u64,
    }
    let file = match open(&folder.join(STATE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        file => file?,
    };
    let mut text = Vec::new();
    file.take(LONGEST_STATE).read_to_end(&mut text)?;
    Ok(serde_json::from_slice(&text).map_or(0, |state: Clears| state.clears))
}

fn open(path: &Path) -> io::Result<File> {
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

fn read(
    segment: &Segment,
    filter: &Filter,
    hidden: &Hidden,
    before: u64,
    room: Room,
) -> io::Result<Part> {
    let file = open(&segment.path)?;
    let mut text: Box<dyn BufRead> = match segment.is_packed() {
        true => Box::new(BufReader::new(MultiGzDecoder::new(BufReader::new(file)))),
        false => Box::new(BufReader::new(file)),
    };
    let mut part = Part::default();
    let mut line = Vec::new();
    for number in 0..before {
        line.clear();
        let read = match (&mut text).take(LONGEST_LINE).read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(read) => read,
            // What came before the damage is still worth showing.
            Err(error) => {
                tracing::warn!("{} is damaged: {error}", segment.path.display());
                break;
            }
        };
        part.read += read as u64;
        // The last one may be written right now.
        let Ok(line) = serde_json::from_slice::<SavedLine>(&line) else { continue };
        part.oldest = Some(part.oldest.map_or(line.at_ms, |oldest| oldest.min(line.at_ms)));
        let Some(line) = filter.take(line, hidden) else { continue };
        part.size += line.text.len();
        part.lines.push_back((number, line));
        // A single line is shown, however long it is.
        while part.lines.len() > room.lines || (part.size > room.bytes && part.lines.len() > 1) {
            if let Some((_, gone)) = part.lines.pop_front() {
                part.size -= gone.text.len();
            }
            part.more_before = part.lines.front().map(|(number, _)| *number);
        }
    }
    Ok(part)
}

/// How long a text to search for may be.
pub const LONGEST_TEXT: usize = 200;

pub fn check_text(text: &str) -> Result<String> {
    if text.chars().count() > LONGEST_TEXT {
        let message = format!("It can have {LONGEST_TEXT} characters at most.");
        return Err(Error::invalid("search", message));
    }
    Ok(text.to_lowercase())
}

#[cfg(test)]
mod tests;
