//! Unpacks the archive that `podnest up` sends, a gzipped tar, into an empty folder. That folder
//! is then built like a fetched commit.
//!
//! Anyone who may deploy can send any bytes, so nothing in the archive is trusted. Links are made
//! only after all files are written. Until then the folder holds no link, so no path can lead out.

use std::{
    cell::Cell,
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, symlink},
    },
    path::{Component, Path, PathBuf},
};

use flate2::bufread::GzDecoder;
use podnest_core::{Error, OrInternal, Result};
use tar::{Archive, Entry, EntryType, PaxExtensions};

const MB: u64 = 1024 * 1024;

/// The biggest archive that is accepted. Whoever receives it can stop reading there.
pub const LARGEST_UPLOAD: u64 = 500 * MB;
const LIMITS: Limits =
    Limits { bytes: 1024 * MB, items: 100_000, links: 10_000, link_parts: 500_000 };

/// Longer paths are not needed by anyone, and all links are kept in memory for a while.
const LONGEST_PATH: usize = 1024;
/// How many folders inside each other a path may name. Each step works on the whole path, and
/// deleting a very deep folder can need more open files than Linux allows.
const DEEPEST: usize = 100;
const LONGEST_NAME: usize = 255;
/// A block of extra fields, which has to be read into memory.
const LONGEST_FIELDS: u64 = 64 * 1024;
/// How many links one path may go through, as on Linux. Each can add a long target, so without this
/// one small link could fill the memory.
const MOST_FOLLOWED: usize = 40;

#[derive(Clone, Copy)]
struct Limits {
    /// Of the unpacked archive, with its headers.
    bytes: u64,
    /// Files, folders and links. A small archive can hold millions of empty ones.
    items: usize,
    links: usize,
    /// The names in the targets of links, counted again each time a link is followed.
    link_parts: usize,
}

/// Unpacks `archive` into the empty folder `into`.
///
/// `Error::Invalid` with the field `source` says what is wrong with the archive. `into` can then
/// hold a part of the files, and the caller deletes it as always. The unpacked files can take 1 GB,
/// so the caller first asks `DiskSpace::check_room_for_build`.
pub async fn unpack(archive: File, into: &Path) -> Result<()> {
    let into = into.to_owned();
    tokio::task::spawn_blocking(move || unpack_within(archive, &into, LIMITS)).await.internal()?
}

fn unpack_within(archive: File, into: &Path, limits: Limits) -> Result<()> {
    if archive.metadata()?.len() > LARGEST_UPLOAD {
        return Err(refused(format!(
            "The upload is too big. It may have up to {} MB.",
            LARGEST_UPLOAD / MB
        )));
    }
    if fs::read_dir(into)?.next().is_some() {
        return Err(Error::Internal(anyhow::anyhow!("the folder for an upload is not empty")));
    }
    let too_big = Cell::new(false);
    let zip = GzDecoder::new(BufReader::new(archive));
    let content = Limited { from: zip, left: limits.bytes, too_big: &too_big };
    let mut unpacking = Unpacking { into, limits, items: 0, links: HashMap::new() };
    unpacking.run(content).map_err(|problem| match problem {
        // Reading stopped at the limit, so what the reader makes of that does not matter.
        _ if too_big.get() => refused(format!(
            "The upload is too big once it is unpacked. It may have up to {} MB.",
            limits.bytes / MB
        )),
        Problem::Archive(error) => {
            tracing::debug!(%error, "an upload could not be read");
            refused("The upload is damaged. Please send it again.")
        }
        Problem::Refused(error) => error,
    })
}

fn refused(message: impl Into<String>) -> Error {
    Error::invalid("source", message)
}

enum Problem {
    /// Reading the archive failed.
    Archive(io::Error),
    Refused(Error),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Refused(error)
    }
}

/// Fails after a number of bytes, and remembers that it did.
struct Limited<'a, R> {
    from: R,
    left: u64,
    too_big: &'a Cell<bool>,
}

impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.from.read(buffer)?;
        let Some(left) = self.left.checked_sub(read as u64) else {
            self.too_big.set(true);
            return Err(io::Error::other("too big"));
        };
        self.left = left;
        Ok(read)
    }
}

/// Fields that come before a file, because they do not fit into its header.
#[derive(Default)]
struct Before {
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
}

/// Where each link is, and what it points to.
type Links = HashMap<PathBuf, PathBuf>;
type Content<'a> = Limited<'a, GzDecoder<BufReader<File>>>;

struct Unpacking<'a> {
    into: &'a Path,
    limits: Limits,
    items: usize,
    links: Links,
}

impl Unpacking<'_> {
    fn run(&mut self, content: Content) -> Result<(), Problem> {
        let mut archive = Archive::new(content);
        let mut before = Before::default();
        // Raw, because the library would read a name of any length into memory.
        for entry in archive.entries().map_err(Problem::Archive)?.raw(true) {
            let mut entry = entry.map_err(Problem::Archive)?;
            match entry.header().entry_type() {
                EntryType::GNULongName => before.path = Some(long_name(&mut entry)?),
                EntryType::GNULongLink => before.link = Some(long_name(&mut entry)?),
                EntryType::XHeader => read_fields(&mut entry, &mut before)?,
                // About the whole archive, such as the commit that `git archive` notes.
                EntryType::XGlobalHeader => {}
                _ => self.add(entry, std::mem::take(&mut before))?,
            }
        }
        // The rest holds the checksum, which shows whether everything arrived.
        let mut content = archive.into_inner();
        io::copy(&mut content, &mut io::sink()).map_err(Problem::Archive)?;
        // A file can hold millions of empty zips, one after the other, that cost only time.
        if !content.from.into_inner().fill_buf().map_err(Problem::Archive)?.is_empty() {
            return Err(Problem::Archive(io::Error::other("there is more after the end")));
        }
        if self.items == 0 {
            return Err(refused("The upload holds no files.").into());
        }
        Ok(self.make_links()?)
    }

    fn add(&mut self, mut entry: Entry<impl Read>, before: Before) -> Result<(), Problem> {
        let path = before.path.unwrap_or_else(|| entry.path_bytes().into_owned());
        let path = clean(&path)?;
        let shown = path.display();
        let kind = entry.header().entry_type();
        if path.as_os_str().is_empty() {
            // The app's own folder, which many programs put first.
            return match kind {
                EntryType::Directory => Ok(()),
                _ => Err(refused("The upload has a file without a name.").into()),
            };
        }
        match kind {
            EntryType::Directory => Ok(self.make_folder(&path)?),
            EntryType::Regular => {
                self.make_folder_of(&path)?;
                self.count(&path)?;
                let runs = entry.header().mode().map_err(Problem::Archive)? & 0o111 != 0;
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    // Only whether it is a program is kept. Other bits could give it more rights.
                    .mode(if runs { 0o755 } else { 0o644 })
                    .open(self.into.join(&path))
                    .map_err(|error| not_written(&path, error))?;
                copy(&mut entry, file, &path)
            }
            EntryType::Symlink => {
                let to = match before.link {
                    Some(to) => to,
                    None => entry.link_name_bytes().unwrap_or_default().into_owned(),
                };
                if to.is_empty() || to.len() > LONGEST_PATH || to.contains(&0) {
                    return Err(refused(format!("The link \"{shown}\" is not valid.")).into());
                }
                self.count(&path)?;
                if self.links.len() == self.limits.links {
                    return Err(refused(format!(
                        "The upload has too many links. It may have up to {}.",
                        self.limits.links
                    ))
                    .into());
                }
                let to = PathBuf::from(OsStr::from_bytes(&to));
                match self.links.insert(path.clone(), to) {
                    None => Ok(()),
                    Some(_) => Err(twice(&path).into()),
                }
            }
            EntryType::Link => Err(refused(format!(
                "\"{shown}\" is a hard link, which an upload may not have. Send a copy of the file."
            ))
            .into()),
            _ => Err(refused(format!(
                "\"{shown}\" is neither a file, a folder nor a link, so it cannot be uploaded."
            ))
            .into()),
        }
    }

    fn count(&mut self, path: &Path) -> Result<()> {
        self.items += 1;
        if self.items > self.limits.items {
            return Err(refused(format!(
                "The upload has too many files, counted up to \"{}\". It may have up to {}.",
                path.display(),
                self.limits.items
            )));
        }
        Ok(())
    }

    fn make_folder_of(&mut self, path: &Path) -> Result<()> {
        path.parent().map_or(Ok(()), |folder| self.make_folder(folder))
    }

    /// Makes a folder and those above it. One that is there already is fine.
    fn make_folder(&mut self, path: &Path) -> Result<()> {
        if path.as_os_str().is_empty() {
            return Ok(());
        }
        let folder = self.into.join(path);
        match fs::symlink_metadata(&folder) {
            Ok(found) if found.is_dir() => return Ok(()),
            Ok(_) => return Err(twice(path)),
            Err(_) => {}
        }
        self.make_folder_of(path)?;
        self.count(path)?;
        fs::create_dir(folder).map_err(|error| not_written(path, error))
    }

    fn make_links(&mut self) -> Result<()> {
        // All are checked first, because where one ends can depend on the others.
        let mut parts = self.limits.link_parts;
        for link in self.links.keys() {
            stays_inside(&self.links, link, &mut parts)?;
        }
        let links = std::mem::take(&mut self.links);
        // The folders first, so that none is made through a link.
        for link in links.keys() {
            self.make_folder_of(link)?;
        }
        for (link, to) in &links {
            symlink(to, self.into.join(link)).map_err(|error| not_written(link, error))?;
        }
        Ok(())
    }
}

/// Follows a link through all others, the way Linux would, but without touching the disk.
/// `parts` is how many more names may be looked at, for all links together.
fn stays_inside(links: &Links, link: &Path, parts: &mut usize) -> Result<()> {
    let bad = |what: &str| Err(refused(format!("The link \"{}\" {what}.", link.display())));
    let mut at = link.parent().unwrap_or(Path::new("")).to_owned();
    let mut depth = at.components().count();
    // The next part is last.
    let mut ahead: Vec<Component> = vec![];
    let mut next = Some(&links[link]);
    let mut followed = 0;
    loop {
        if let Some(to) = next.take() {
            followed += 1;
            if followed > MOST_FOLLOWED {
                return bad("never ends");
            }
            let before = ahead.len();
            ahead.extend(to.components().rev());
            let Some(left) = parts.checked_sub(ahead.len() - before) else {
                return Err(refused("The links in the upload are too long to be followed."));
            };
            *parts = left;
        }
        match ahead.pop() {
            None => return Ok(()),
            Some(Component::CurDir) => {}
            Some(Component::Normal(name)) => {
                at.push(name);
                next = links.get(&at);
                if next.is_some() {
                    at.pop();
                } else {
                    depth += 1;
                }
                if depth > DEEPEST {
                    return bad("goes through too many folders");
                }
            }
            Some(Component::ParentDir) if at.pop() => depth -= 1,
            Some(_) => return bad("leads out of the app's folder, so it cannot be uploaded"),
        }
    }
}

/// A path below the app's folder, without "./". Empty for the folder itself.
fn clean(path: &[u8]) -> Result<PathBuf> {
    let shown = String::from_utf8_lossy(&path[..path.len().min(LONGEST_NAME)]).into_owned();
    let mut clean = PathBuf::new();
    for part in Path::new(OsStr::from_bytes(path)).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) if name.len() <= LONGEST_NAME && !path.contains(&0) => {
                clean.push(name);
            }
            Component::Normal(_) => {
                return Err(refused(format!("The name \"{shown}\" is too long or not valid.")));
            }
            _ => {
                return Err(refused(format!("\"{shown}\" is outside the app's folder.")));
            }
        }
    }
    if clean.components().count() > DEEPEST {
        return Err(refused(format!(
            "\"{shown}\" is too deep. A path may have up to {DEEPEST} folders."
        )));
    }
    if path.len() > LONGEST_PATH {
        return Err(refused(format!("The name \"{shown}\" is too long or not valid.")));
    }
    Ok(clean)
}

fn read_small(entry: &mut Entry<impl Read>) -> Result<Vec<u8>, Problem> {
    if entry.size() > LONGEST_FIELDS {
        return Err(refused("The upload has a name that is too long.").into());
    }
    let mut bytes = vec![];
    entry.read_to_end(&mut bytes).map_err(Problem::Archive)?;
    if bytes.len() as u64 != entry.size() {
        return Err(Problem::Archive(io::ErrorKind::UnexpectedEof.into()));
    }
    Ok(bytes)
}

fn long_name(entry: &mut Entry<impl Read>) -> Result<Vec<u8>, Problem> {
    let mut name = read_small(entry)?;
    if name.last() == Some(&0) {
        name.pop();
    }
    Ok(name)
}

fn read_fields(entry: &mut Entry<impl Read>, before: &mut Before) -> Result<(), Problem> {
    for field in PaxExtensions::new(&read_small(entry)?) {
        let field = field.map_err(Problem::Archive)?;
        match field.key_bytes() {
            b"path" => before.path = Some(field.value_bytes().into()),
            b"linkpath" => before.link = Some(field.value_bytes().into()),
            // Only for files over 8 GB. Ignoring it would read the file's content as headers.
            b"size" => return Err(refused("The upload has a file that is too big.").into()),
            // The content is only the filled parts, and the real name is in another field.
            key if key.starts_with(b"GNU.sparse.") => {
                return Err(
                    refused("The upload has a sparse file. Pack it as a normal file.").into()
                );
            }
            _ => {}
        }
    }
    Ok(())
}

/// Like `io::copy`, but tells a bad archive from a full disk.
fn copy(entry: &mut Entry<impl Read>, mut to: File, path: &Path) -> Result<(), Problem> {
    let mut left = entry.size();
    let mut buffer = vec![0; 64 * 1024];
    while left > 0 {
        let read = entry.read(&mut buffer).map_err(Problem::Archive)?;
        if read == 0 {
            return Err(Problem::Archive(io::ErrorKind::UnexpectedEof.into()));
        }
        to.write_all(&buffer[..read]).map_err(|error| not_written(path, error))?;
        left = left.saturating_sub(read as u64);
    }
    Ok(())
}

fn twice(path: &Path) -> Error {
    refused(format!("\"{}\" is in the upload twice.", path.display()))
}

fn not_written(path: &Path, error: io::Error) -> Error {
    match error.kind() {
        // Also a file where another one needs a folder.
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => twice(path),
        io::ErrorKind::StorageFull => {
            Error::conflict("The server's disk is full. Free some space and try again.")
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Seek, os::unix::fs::PermissionsExt};

    use flate2::{Compression, write::GzEncoder};
    use tar::{Builder, Header};

    use super::*;

    const SMALL: Limits = Limits { bytes: 64 * 1024, items: 20, links: 5, link_parts: 100 };

    /// Writes any name into a header, also those the library refuses.
    fn header(kind: EntryType, name: &str, size: usize) -> Header {
        let mut header = Header::new_gnu();
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o644);
        header.set_size(size as u64);
        header.set_cksum();
        header
    }

    type Tar = Builder<Vec<u8>>;

    fn put(tar: &mut Tar, kind: EntryType, name: &str, content: &[u8]) {
        tar.append(&header(kind, name, content.len()), content).unwrap();
    }

    fn file(tar: &mut Tar, name: &str) {
        put(tar, EntryType::Regular, name, name.as_bytes());
    }

    fn link_as(tar: &mut Tar, kind: EntryType, name: &str, to: &str) {
        let mut header = header(kind, name, 0);
        header.as_gnu_mut().unwrap().linkname[..to.len()].copy_from_slice(to.as_bytes());
        header.set_cksum();
        tar.append(&header, io::empty()).unwrap();
    }

    fn link(tar: &mut Tar, name: &str, to: &str) {
        link_as(tar, EntryType::Symlink, name, to);
    }

    fn zip(bytes: &[u8]) -> Vec<u8> {
        let mut zip = GzEncoder::new(vec![], Compression::fast());
        zip.write_all(bytes).unwrap();
        zip.finish().unwrap()
    }

    fn sent(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.rewind().unwrap();
        file
    }

    /// Everything below the folder that the archive is unpacked in, to see also what got out.
    struct Unpacked {
        dir: tempfile::TempDir,
        result: Result<()>,
    }

    impl Unpacked {
        fn bytes(bytes: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let into = dir.path().join("a/app");
            fs::create_dir_all(&into).unwrap();
            let result = unpack_within(sent(bytes), &into, SMALL);
            Self { dir, result }
        }

        fn app(&self) -> PathBuf {
            self.dir.path().join("a/app")
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.app().join(path)).unwrap()
        }

        fn refused(self, because: &str) {
            let error = self.result.unwrap_err();
            assert_eq!(error.code(), "invalid", "{error}");
            assert!(error.public_message().contains(because), "{because}: {error}");
            assert_eq!(fs::read_dir(self.dir.path()).unwrap().count(), 1, "{because}");
            assert_eq!(fs::read_dir(self.dir.path().join("a")).unwrap().count(), 1, "{because}");
        }
    }

    fn unpacked(fill: impl FnOnce(&mut Tar)) -> Unpacked {
        let mut tar = Builder::new(vec![]);
        fill(&mut tar);
        Unpacked::bytes(&zip(&tar.into_inner().unwrap()))
    }

    #[test]
    fn files_folders_and_links_arrive() {
        let done = unpacked(|tar| {
            put(tar, EntryType::Directory, "./", b"");
            put(tar, EntryType::Directory, "empty/", b"");
            file(tar, "./index.js");
            file(tar, "src/deep/a.txt");
            // Before the folder it points into, and one that points to nothing yet.
            link(tar, "src/up", "../index.js");
            link(tar, "latest", "src/deep");
            link(tar, "later", "dist/out");
            let mut program = header(EntryType::Regular, "run.sh", 0);
            program.set_mode(0o4777);
            program.set_cksum();
            tar.append(&program, io::empty()).unwrap();
        });
        done.result.as_ref().unwrap();
        assert_eq!(done.read("index.js"), "./index.js");
        assert_eq!(done.read("src/up"), "./index.js");
        assert_eq!(done.read("latest/a.txt"), "src/deep/a.txt");
        assert!(done.app().join("empty").is_dir());
        assert!(done.app().join("later").is_symlink());
        let mode = |path: &str| fs::metadata(done.app().join(path)).unwrap().permissions().mode();
        assert_eq!(mode("run.sh") & 0o7000, 0);
        assert_ne!(mode("run.sh") & 0o100, 0);
        assert_eq!(mode("index.js") & 0o111, 0);
    }

    #[test]
    fn long_names_arrive_in_both_ways_of_writing_them() {
        let long = format!("{}/{}.txt", "a-longer-folder/".repeat(12), "n".repeat(120));
        let gnu = unpacked(|tar| {
            tar.append_data(&mut header(EntryType::Regular, "", 2), &long, &b"hi"[..]).unwrap();
            let mut to = header(EntryType::Symlink, "", 0);
            tar.append_link(&mut to, "link", &long).unwrap();
        });
        let pax = unpacked(|tar| {
            tar.append_pax_extensions([("path", long.as_bytes()), ("mtime", b"1.5")]).unwrap();
            put(tar, EntryType::Regular, "short", b"hi");
            tar.append_pax_extensions([("linkpath", long.as_bytes())]).unwrap();
            link(tar, "link", "short");
        });
        for done in [gnu, pax] {
            done.result.as_ref().unwrap();
            assert_eq!(done.read(&long), "hi");
            assert_eq!(done.read("link"), "hi");
        }
    }

    #[test]
    fn paths_that_lead_out_are_refused() {
        for path in ["../evil", "/evil", "a/../../evil", "a/..", "..", "./../evil"] {
            unpacked(|tar| file(tar, path)).refused("outside the app's folder");
            unpacked(|tar| put(tar, EntryType::Directory, path, b""))
                .refused("outside the app's folder");
            unpacked(|tar| link(tar, path, "x")).refused("outside the app's folder");
            unpacked(|tar| {
                tar.append_pax_extensions([("path", path.as_bytes())]).unwrap();
                file(tar, "good");
            })
            .refused("outside the app's folder");
        }
        unpacked(|tar| {
            put(tar, EntryType::GNULongName, "././@LongLink", b"../evil\0");
            file(tar, "good");
        })
        .refused("outside the app's folder");
    }

    #[test]
    fn links_that_lead_out_are_refused() {
        for to in ["/etc/passwd", "..", "../evil", "a/../../evil", "./../.."] {
            unpacked(|tar| link(tar, "link", to)).refused("leads out");
        }
        unpacked(|tar| {
            tar.append_pax_extensions([("linkpath", b"/etc".as_slice())]).unwrap();
            link(tar, "link", "good");
        })
        .refused("leads out");
        // Each looks fine alone: "here" is the folder itself, so "here/.." is above it.
        unpacked(|tar| {
            link(tar, "here", ".");
            link(tar, "out", "here/here/../../evil");
        })
        .refused("leads out");
        unpacked(|tar| {
            file(tar, "a/b/c/file");
            link(tar, "x/y/up", "../..");
            link(tar, "a/b/c/out", "../../../x/y/up/../evil");
        })
        .refused("leads out");
        unpacked(|tar| {
            link(tar, "one", "two");
            link(tar, "two", "one");
        })
        .refused("never ends");
        unpacked(|tar| link(tar, "link", "")).refused("not valid");
    }

    fn links(all: impl IntoIterator<Item = (String, String)>) -> Links {
        all.into_iter().map(|(link, to)| (link.into(), to.into())).collect()
    }

    #[test]
    fn a_link_is_followed_forty_times_as_on_linux() {
        let chain =
            |length: u32| links((0..length).map(|i| (format!("{i}"), format!("{}", i + 1))));
        let follow = |links: &Links| stays_inside(links, Path::new("0"), &mut 1000);
        follow(&chain(40)).unwrap();
        let error = follow(&chain(41)).unwrap_err();
        assert!(error.public_message().contains("never ends"), "{error}");
    }

    #[test]
    fn following_links_has_one_limit_for_all_of_them() {
        // A small link that adds 500 names each time it is followed.
        let grows = links([("a".into(), "a/".repeat(500))]);
        let mut parts = 2100;
        let error = stays_inside(&grows, Path::new("a"), &mut parts).unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
        assert_eq!(parts, 100);

        // Each is fine alone, but they share what is left.
        let round = |i: u32| (format!("l{i}"), format!("{}z", "y/../".repeat(12)));
        unpacked(|tar| link(tar, "l", &round(0).1)).result.unwrap();
        unpacked(|tar| (0..5).map(round).for_each(|(name, to)| link(tar, &name, &to)))
            .refused("too long");
    }

    #[test]
    fn deep_folders_are_refused() {
        let deep = |folders: usize| format!("{}f", "d/".repeat(folders));
        let clean = |folders| clean(deep(folders).as_bytes());
        clean(99).unwrap();
        assert!(clean(100).unwrap_err().public_message().contains("too deep"));
        let error = stays_inside(&links([("a".into(), deep(100))]), Path::new("a"), &mut 1000);
        assert!(error.unwrap_err().public_message().contains("too many folders"));
    }

    #[test]
    fn nothing_is_written_through_a_link() {
        for first in [true, false] {
            unpacked(|tar| {
                file(tar, "real/file");
                if first {
                    link(tar, "link", "real");
                }
                file(tar, "link/file");
                if !first {
                    link(tar, "link", "real");
                }
            })
            .refused("twice");
        }
        // A link that would replace the file behind it.
        unpacked(|tar| {
            link(tar, "a", "b");
            file(tar, "a");
        })
        .refused("twice");
        unpacked(|tar| {
            link(tar, "a", "b");
            link(tar, "a/c", "d");
        })
        .refused("twice");
    }

    #[test]
    fn a_name_can_be_used_once() {
        unpacked(|tar| {
            file(tar, "a");
            file(tar, "./a");
        })
        .refused("twice");
        unpacked(|tar| {
            file(tar, "a");
            file(tar, "a/b");
        })
        .refused("twice");
        unpacked(|tar| {
            link(tar, "a", "b");
            link(tar, "a", "c");
        })
        .refused("twice");
    }

    #[test]
    fn only_files_folders_and_links_are_allowed() {
        for kind in [EntryType::Char, EntryType::Block, EntryType::Fifo, EntryType::GNUSparse] {
            unpacked(|tar| put(tar, kind, "device", b"")).refused("neither a file");
        }
        unpacked(|tar| {
            file(tar, "a");
            link_as(tar, EntryType::Link, "b", "a");
        })
        .refused("hard link");
        unpacked(|tar| link_as(tar, EntryType::Link, "b", "/etc/shadow")).refused("hard link");
        // The newer way to write a sparse file, which looks like a normal one.
        unpacked(|tar| {
            tar.append_pax_extensions([("GNU.sparse.major", b"1".as_slice())]).unwrap();
            file(tar, "GNUSparseFile.0/a");
        })
        .refused("sparse");
    }

    #[test]
    fn what_is_too_big_is_refused() {
        let zeros = vec![0; 80 * 1024];
        unpacked(|tar| put(tar, EntryType::Regular, "big", &zeros)).refused("too big");
        // The size counts, also where the content is skipped.
        unpacked(|tar| put(tar, EntryType::XGlobalHeader, "fields", &zeros)).refused("too big");
        // After the end of the tar, where only the checksum should be.
        let mut tar = Builder::new(vec![]);
        file(&mut tar, "a");
        let mut bytes = tar.into_inner().unwrap();
        bytes.extend(&zeros);
        Unpacked::bytes(&zip(&bytes)).refused("too big");
        unpacked(|tar| {
            tar.append_pax_extensions([("size", b"99999999999".as_slice())]).unwrap();
            file(tar, "a");
        })
        .refused("too big");

        let huge = sent(b"");
        huge.set_len(LARGEST_UPLOAD + 1).unwrap();
        let into = tempfile::tempdir().unwrap();
        let error = unpack_within(huge, into.path(), SMALL).unwrap_err();
        assert!(error.public_message().contains("up to 500 MB"), "{error}");
    }

    #[test]
    fn long_names_do_not_fill_the_memory() {
        let mut limits = SMALL;
        limits.bytes = 10 * MB;
        for kind in [EntryType::GNULongName, EntryType::GNULongLink, EntryType::XHeader] {
            let mut tar = Builder::new(vec![]);
            put(&mut tar, kind, "x", &vec![b'a'; 1024 * 1024]);
            let bytes = zip(&tar.into_inner().unwrap());
            let into = tempfile::tempdir().unwrap();
            let error = unpack_within(sent(&bytes), into.path(), limits).unwrap_err();
            assert!(error.public_message().contains("too long"), "{error}");
        }
        for name in ["n".repeat(256), format!("{}/", "n".repeat(200)).repeat(6)] {
            unpacked(|tar| {
                put(tar, EntryType::GNULongName, "x", name.as_bytes());
                file(tar, "a");
            })
            .refused("too long");
        }
    }

    #[test]
    fn too_many_files_are_refused() {
        let many = |tar: &mut Tar| (0..21).for_each(|i| file(tar, &i.to_string()));
        unpacked(many).refused("too many files");
        // One file, but its path makes more folders than allowed.
        unpacked(|tar| file(tar, &"d/".repeat(30))).refused("too many files");
        unpacked(|tar| (0..6).for_each(|i| link(tar, &format!("l{i}"), "x")))
            .refused("too many links");
    }

    #[test]
    fn damaged_uploads_are_refused() {
        let mut tar = Builder::new(vec![]);
        let noise: Vec<u8> = (0..9000_u32).map(|i| ((i * i) >> 3) as u8).collect();
        put(&mut tar, EntryType::Regular, "a", &noise);
        let plain = tar.into_inner().unwrap();
        let good = zip(&plain);
        Unpacked::bytes(&good).result.unwrap();

        Unpacked::bytes(&good[..good.len() / 2]).refused("damaged");
        // Only the checksum is missing, or wrong.
        Unpacked::bytes(&good[..good.len() - 4]).refused("damaged");
        let mut wrong = good.clone();
        let at = wrong.len() - 6;
        wrong[at] ^= 1;
        Unpacked::bytes(&wrong).refused("damaged");
        // The zip is whole, but the tar in it ends early.
        Unpacked::bytes(&zip(&plain[..2000])).refused("damaged");
        Unpacked::bytes(&plain).refused("damaged");
        // Something after the end, such as many empty zips.
        Unpacked::bytes(&[&good[..], &zip(b"")].concat()).refused("damaged");
        Unpacked::bytes(b"").refused("damaged");
        unpacked(|_| {}).refused("no files");
    }

    #[test]
    fn only_an_empty_folder_is_filled() {
        let into = tempfile::tempdir().unwrap();
        symlink("/tmp", into.path().join("link")).unwrap();
        let error = unpack_within(sent(b""), into.path(), SMALL).unwrap_err();
        assert_eq!(error.code(), "internal");
    }
}
