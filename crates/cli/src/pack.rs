//! Packs a folder into the file that `podnest up` sends.

use std::{
    fs::File,
    io::{Read, Seek},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use flate2::{Compression, write::GzEncoder};
use ignore::WalkBuilder;
use tar::{EntryType, Header, HeaderMode};

use crate::config::FOLDER;

pub struct Packed {
    /// A gzipped tar without a name, which the system removes by itself.
    pub file: File,
    pub files: usize,
    pub bytes: u64,
    /// Files with secrets, which stay on this computer.
    pub secrets: Vec<PathBuf>,
    /// Links that lead out of the folder.
    pub links: Vec<PathBuf>,
}

/// Takes everything except what `.gitignore` and `.podnestignore` name, and what never belongs on
/// a server.
pub fn pack(folder: &Path) -> Result<Packed> {
    let in_git = folder.ancestors().any(|folder| folder.join(".git").exists());
    let mut walk = WalkBuilder::new(folder);
    walk.hidden(false)
        .ignore(false)
        .add_custom_ignore_filename(".podnestignore")
        // Without Git, a `.gitignore` further up has nothing to do with this folder.
        .parents(in_git)
        .require_git(in_git)
        .sort_by_file_path(Path::cmp)
        .filter_entry(|entry| {
            !entry
                .file_name()
                .to_str()
                .is_some_and(|name| [".git", FOLDER, "node_modules", ".DS_Store"].contains(&name))
        });

    let zip = GzEncoder::new(tempfile::tempfile()?, Compression::default());
    let mut tar = tar::Builder::new(zip);
    let (mut files, mut secrets, mut links) = (0, Vec::new(), Vec::new());
    for entry in walk.build() {
        let entry = entry?;
        let path = entry.path().strip_prefix(folder)?;
        let Some(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            let to = std::fs::read_link(entry.path())?;
            if stays_inside(path, &to) {
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Symlink);
                header.set_size(0);
                header.set_mode(0o777);
                tar.append_link(&mut header, path, &to)?;
                files += 1;
            } else {
                links.push(path.to_owned());
            }
        } else if kind.is_file() {
            if is_secret(path) {
                secrets.push(path.to_owned());
                continue;
            }
            add(&mut tar, entry.path(), path)
                .with_context(|| format!("{} could not be packed", path.display()))?;
            files += 1;
        }
    }
    let mut file = tar.into_inner()?.finish()?;
    let bytes = file.stream_position()?;
    file.rewind()?;
    Ok(Packed { file, files, bytes, secrets, links })
}

fn add(tar: &mut tar::Builder<GzEncoder<File>>, from: &Path, path: &Path) -> Result<()> {
    let file = File::open(from)?;
    let about = file.metadata()?;
    let mut header = Header::new_gnu();
    // Without the times and the owner on this computer.
    header.set_metadata_in_mode(&about, HeaderMode::Deterministic);
    if cfg!(windows) {
        // Windows does not know which files are programs, and a build may start one, such as ./mvnw.
        header.set_mode(0o755);
    }
    let mut content = file.take(about.len());
    tar.append_data(&mut header, path, &mut content)?;
    if content.limit() > 0 {
        bail!("it became shorter while it was read. Try again.");
    }
    Ok(())
}

fn is_secret(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    name == ".env" || name.starts_with(".env.") && name.ends_with(".local")
}

fn stays_inside(link: &Path, to: &Path) -> bool {
    let mut depth = link.components().count() - 1;
    for part in to.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}
