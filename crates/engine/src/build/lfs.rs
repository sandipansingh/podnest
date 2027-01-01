//! Files that a repository keeps in Git LFS. Git itself holds only a small text for each, the
//! pointer, which says what belongs there.

use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// What the makers of Git LFS allow for a pointer.
const LONGEST_POINTER: u64 = 1024;
const START: &str = "version https://git-lfs.github.com/spec/";

/// The names in an answer of `git ls-files -s -z`, but only of plain files.
pub fn names(listed: &[u8]) -> Vec<PathBuf> {
    let entries = listed.split(|byte| *byte == 0).filter(|entry| entry.starts_with(b"100"));
    entries
        .filter_map(|entry| {
            let tab = entry.iter().position(|byte| *byte == b'\t')?;
            Some(PathBuf::from(OsStr::from_bytes(&entry[tab + 1..])))
        })
        .collect()
}

/// Whether a file is only a pointer. One that was added without Git LFS is all there.
pub fn is_pointer(file: &Path) -> bool {
    let meta = fs::symlink_metadata(file);
    meta.is_ok_and(|meta| meta.is_file() && meta.len() < LONGEST_POINTER)
        && fs::read(file).is_ok_and(|text| text.starts_with(START.as_bytes()))
}

/// For the log of a deploy.
pub fn missing(files: &[PathBuf]) -> Option<String> {
    let first = files.first()?;
    let many = match files.len() {
        1 => "1 file is".to_owned(),
        count => format!("{count} files are"),
    };
    Some(format!(
        "Warning: {many} kept in Git LFS, such as {first:?}. Podnest does not get those yet, so the \
         app has a short text in their place."
    ))
}
