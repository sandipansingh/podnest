//! Where older logs are on the disk. `engine` writes these files and `web` only reads them.
//!
//! Each service has a folder with numbered files, and the newest one is still written to. A full
//! one is packed, and its name then says from when to when its lines are:
//! `0000000007-1798675200000-1798678800000.jsonl.gz`.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use podnest_core::Stream;
use serde::{Deserialize, Serialize};

/// In the data folder, beside the database.
const FOLDER: &str = "old-logs";
/// In the folder of a service: what `engine` knows about its files.
pub const STATE: &str = "state.json";
/// A state is a few KB. Anything longer was not written by Podnest.
pub const LONGEST_STATE: u64 = 1024 * 1024;

/// One line, as it is saved. The names are short because there are many.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLine {
    #[serde(rename = "a")]
    pub at_ms: i64,
    /// The name of the app, or of the service in a Compose file.
    #[serde(rename = "f")]
    pub source: String,
    #[serde(rename = "s")]
    pub stream: Stream,
    /// The version that wrote it. A database has none.
    #[serde(rename = "d", default, skip_serializing_if = "Option::is_none")]
    pub deploy_id: Option<String>,
    #[serde(rename = "t")]
    pub text: String,
}

/// One file with lines, in the order in which they were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub number: u64,
    /// The times of its first and last line. The newest file does not have them in its name.
    pub times: Option<(i64, i64)>,
    pub bytes: u64,
    pub path: PathBuf,
}

impl Segment {
    pub fn is_packed(&self) -> bool {
        self.times.is_some()
    }
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

pub fn folder_of(data_dir: &Path, service_id: &str) -> PathBuf {
    folder(data_dir).join(service_id)
}

pub fn open_name(number: u64) -> String {
    format!("{number:010}.jsonl")
}

pub fn packed_name(number: u64, (from, to): (i64, i64)) -> String {
    format!("{number:010}-{from}-{to}.jsonl.gz")
}

/// The files of a service, the oldest first. A service without any has no folder.
///
/// A file can be there packed and not packed, for a moment or after a crash. Then only the packed
/// one counts.
pub fn segments(folder: &Path) -> io::Result<Vec<Segment>> {
    // `web` can write here too, and a link could lead anywhere.
    match folder.symlink_metadata() {
        Ok(there) if there.is_dir() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let mut segments = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let Some((number, times)) = entry.file_name().to_str().and_then(read_name) else {
            continue;
        };
        match entry.metadata() {
            Ok(file) if file.is_file() => {
                let bytes = file.len();
                segments.push(Segment { number, times, bytes, path: entry.path() });
            }
            Ok(_) => {}
            // It was packed or deleted just now.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    segments.sort_by_key(|segment| (segment.number, !segment.is_packed()));
    segments.dedup_by_key(|segment| segment.number);
    Ok(segments)
}

fn read_name(name: &str) -> Option<(u64, Option<(i64, i64)>)> {
    if let Some(name) = name.strip_suffix(".jsonl") {
        return Some((name.parse().ok()?, None));
    }
    let mut parts = name.strip_suffix(".jsonl.gz")?.split('-');
    let number = parts.next()?.parse().ok()?;
    let times = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some((number, Some(times)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_listed_from_old_to_new_and_never_twice() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str| fs::write(folder.path().join(name), "x").unwrap();
        for name in [
            &*open_name(12),
            &open_name(3),
            &packed_name(3, (10, 20)),
            &packed_name(2, (1, 9)),
            "state.json",
            "0000000001-1.jsonl.gz",
            "packing.tmp",
        ] {
            write(name);
        }
        std::os::unix::fs::symlink("/etc/passwd", folder.path().join(open_name(20))).unwrap();
        let found: Vec<_> = segments(folder.path())
            .unwrap()
            .into_iter()
            .map(|segment| (segment.number, segment.times))
            .collect();
        assert_eq!(found, [(2, Some((1, 9))), (3, Some((10, 20))), (12, None)]);
        assert_eq!(segments(&folder.path().join("none")).unwrap(), []);
    }
}
