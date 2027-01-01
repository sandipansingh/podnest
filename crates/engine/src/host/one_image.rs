//! Reads the file of an image from a server that Podnest does not trust.
//!
//! A server can belong to a team, which can make its Docker answer with anything. `docker load`
//! gives the image all names that the file asks for, also one of another team's app. So the file is
//! written again here: only its parts are taken over, and the one name that was asked for.

use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    io::{self, Read, Write},
    pin::Pin,
    rc::Rc,
    task::{self, Poll, ready},
};

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tar::{Archive, Builder, Entry, EntryType, Header};
use tokio::{
    io::{AsyncRead, DuplexStream, ReadBuf},
    task::JoinHandle,
};
use tokio_util::{
    io::{ReaderStream, StreamReader, SyncIoBridge},
    sync::{CancellationToken, DropGuard},
};

use super::BoxRead;

/// The lists in the file. They hold a few lines.
const MOST_BYTES: u64 = 1024 * 1024;

/// Longer than everything that stands between two files of a real archive.
const MOST_BETWEEN: u64 = 256 * 1024;
/// More files than any image has.
const MOST_PARTS: usize = 10_000;

/// Goes through an archive that anyone may have made. Reading fails if it is not whole, or not like
/// an archive that a program would make.
pub(crate) fn each<R: Read>(
    file: R,
    mut look: impl FnMut(&mut Entry<'_, Careful<R>>) -> io::Result<()>,
) -> io::Result<()> {
    let left = Rc::new(Cell::new(None));
    let mut archive = Archive::new(Careful { read: file, left: left.clone() });
    let mut entries = archive.entries()?;
    for count in 0.. {
        // The names of the next file are read whole into memory, whatever length they claim.
        left.set(Some(MOST_BETWEEN));
        let Some(entry) = entries.next() else { break };
        let mut entry = entry?;
        left.set(None);
        if count == MOST_PARTS {
            return Err(io::Error::other("the archive holds too many files"));
        }
        look(&mut entry)?;
        // What nobody looked at does not count for the next one.
        io::copy(&mut entry, &mut io::sink())?;
    }
    left.set(None);
    // Only its end shows that the file came whole.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(())
}

/// Stops when more is read than is `left`.
pub(crate) struct Careful<R> {
    read: R,
    left: Rc<Cell<Option<u64>>>,
}

impl<R: Read> Read for Careful<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.read.read(buffer)?;
        if let Some(left) = self.left.get() {
            let left = left.checked_sub(count as u64);
            self.left.set(Some(
                left.ok_or_else(|| io::Error::other("the archive has a name that is too long"))?,
            ));
        }
        Ok(count)
    }
}

/// The same image, with this name and no other. Reading fails if the file is not one whole image.
pub fn only(file: BoxRead, name: &str) -> BoxRead {
    let (read, write) = tokio::io::duplex(64 * 1024);
    let name = name.to_owned();
    // A server that stops in the middle would otherwise keep a thread busy after everyone left.
    let stop = CancellationToken::new();
    let file = ReaderStream::new(file).take_until(stop.clone().cancelled_owned());
    let file = SyncIoBridge::new(StreamReader::new(Box::pin(file)));
    let write = SyncIoBridge::new(write);
    let task = tokio::task::spawn_blocking(move || rewrite(file, write, &name));
    Box::pin(Rewritten { read, task: Some(task), _stop: stop.drop_guard() })
}

struct Rewritten {
    read: DuplexStream,
    task: Option<JoinHandle<io::Result<()>>>,
    _stop: DropGuard,
}

impl AsyncRead for Rewritten {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (before, room) = (buffer.filled().len(), buffer.remaining() > 0);
        ready!(Pin::new(&mut self.read).poll_read(cx, buffer))?;
        if room
            && buffer.filled().len() == before
            && let Some(task) = &mut self.task
        {
            // An error must not look like the end.
            let result = ready!(Pin::new(task).poll(cx));
            self.task = None;
            result.map_err(io::Error::other)??;
        }
        Poll::Ready(Ok(()))
    }
}

/// `manifest.json`, which Docker's older image store reads.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Image {
    config: String,
    layers: Vec<String>,
}

/// `index.json`, which the newer one reads.
#[derive(Deserialize)]
struct Index {
    manifests: Vec<Manifest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    media_type: String,
    digest: String,
    size: u64,
}

fn rewrite(file: impl Read, write: impl Write, name: &str) -> io::Result<()> {
    let mut new = Builder::new(write);
    let mut parts = BTreeSet::new();
    let mut lists = HashMap::new();
    each(file, |entry| {
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            return Ok(());
        }
        let path = String::from_utf8(entry.path_bytes().into_owned()).map_err(io::Error::other)?;
        let size = entry.size();
        if ["manifest.json", "index.json"].contains(&&*path) && kind.is_file() {
            if size > MOST_BYTES || lists.contains_key(&path) {
                return Err(wrong(&path));
            }
            let mut list = Vec::new();
            entry.read_to_end(&mut list)?;
            lists.insert(path, list);
        } else if ["oci-layout", "repositories"].contains(&&*path) {
            // Written again below, or only for Docker before 1.10.
        } else if is_part(&path) && parts.insert(path.clone()) {
            // Docker before 25 saves a layer that occurs twice as a link to the first.
            let mut header = header(kind, size);
            if kind.is_symlink() {
                let to = entry.link_name_bytes().unwrap_or_default().into_owned();
                let to = String::from_utf8(to).map_err(io::Error::other)?;
                if size != 0 || !to.strip_prefix("../").is_some_and(is_part) {
                    return Err(wrong(&path));
                }
                new.append_link(&mut header, &path, &to)?;
            } else if kind.is_file() {
                new.append_data(&mut header, &path, Exactly { read: entry, left: size })?;
            } else {
                return Err(wrong(&path));
            }
        } else {
            return Err(wrong(&path));
        }
        Ok(())
    })?;

    let mut add = |path: &str, list: Value| {
        let list = list.to_string();
        let mut header = header(EntryType::Regular, list.len() as u64);
        new.append_data(&mut header, path, list.as_bytes())
    };
    let bad = |_| wrong("manifest.json");
    let list = lists.get("manifest.json").ok_or_else(|| wrong("manifest.json"))?;
    let [image] = &serde_json::from_slice::<Vec<Image>>(list).map_err(bad)?[..] else {
        return Err(wrong("manifest.json"));
    };
    if !image.layers.iter().chain([&image.config]).all(|part| parts.contains(part)) {
        return Err(wrong("manifest.json"));
    }
    if let Some(list) = lists.get("index.json") {
        let index: Index = serde_json::from_slice(list).map_err(|_| wrong("index.json"))?;
        let [manifest] = &index.manifests[..] else { return Err(wrong("index.json")) };
        let digest = manifest.digest.strip_prefix("sha256:").unwrap_or_default();
        if !parts.contains(&format!("blobs/sha256/{digest}")) {
            return Err(wrong("index.json"));
        }
        add("oci-layout", json!({ "imageLayoutVersion": "1.0.0" }))?;
        add(
            "index.json",
            json!({
                "schemaVersion": 2,
                "mediaType": "application/vnd.oci.image.index.v1+json",
                "manifests": [{
                    "mediaType": manifest.media_type,
                    "digest": manifest.digest,
                    "size": manifest.size,
                    "annotations": {
                        "io.containerd.image.name": full(name),
                        "org.opencontainers.image.ref.name": tag(name),
                    },
                }],
            }),
        )?;
    }
    add(
        "manifest.json",
        json!([{ "Config": image.config, "RepoTags": [name], "Layers": image.layers }]),
    )?;
    new.into_inner()?.flush()
}

fn header(kind: EntryType, size: u64) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o644);
    header
}

fn wrong(path: &str) -> io::Error {
    let path: String = path.chars().take(100).collect();
    io::Error::other(format!("the file of the image has an unexpected {path:?}"))
}

/// `blobs/sha256/<id>`, and from Docker before 25 `<id>.json` and `<id>/layer.tar`.
fn is_part(path: &str) -> bool {
    let is_id = |id: &str| {
        id.len() == 64 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    if let Some(id) = path.strip_prefix("blobs/sha256/").or(path.strip_suffix(".json")) {
        return is_id(id);
    }
    path.split_once('/')
        .is_some_and(|(id, file)| is_id(id) && ["layer.tar", "json", "VERSION"].contains(&file))
}

fn tag(name: &str) -> &str {
    let last = name.rsplit('/').next().unwrap_or(name);
    last.split_once(':').map_or("latest", |(_, tag)| tag)
}

/// The name as `containerd` writes it, with the registry.
fn full(name: &str) -> String {
    let name = if tag(name) == "latest" && !name.ends_with(":latest") {
        format!("{name}:latest")
    } else {
        name.into()
    };
    match name.split_once('/') {
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => name,
        Some(_) => format!("docker.io/{name}"),
        None => format!("docker.io/library/{name}"),
    }
}

/// Fails if there is less than the file said. Otherwise the next part would begin in this one.
struct Exactly<R> {
    read: R,
    left: u64,
}

impl<R: Read> Read for Exactly<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.read.read(buffer)?;
        self.left = self.left.saturating_sub(count as u64);
        if count == 0 && self.left > 0 && !buffer.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    const NAME: &str = "podnest-app/svc_1:dep_1";

    fn blob(letter: char) -> String {
        format!("blobs/sha256/{}", letter.to_string().repeat(64))
    }

    fn file(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut file = Builder::new(Vec::new());
        for (path, text) in parts {
            let mut header = header(EntryType::Regular, text.len() as u64);
            // Not `append_data`, because it refuses the paths that an attacker would use.
            header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            file.append(&header, text.as_bytes()).unwrap();
        }
        file.into_inner().unwrap()
    }

    fn manifest(names: &str) -> String {
        format!(r#"[{{"Config":"{}","RepoTags":{names},"Layers":["{}"]}}]"#, blob('a'), blob('b'))
    }

    fn index(names: &[&str]) -> String {
        let one = |name: &&str| {
            json!({ "mediaType": "m", "digest": blob('c').replace("blobs/sha256/", "sha256:"),
                "size": 1, "annotations": { "io.containerd.image.name": name } })
        };
        json!({ "manifests": names.iter().map(one).collect::<Vec<_>>() }).to_string()
    }

    async fn read(file: Vec<u8>) -> io::Result<HashMap<String, String>> {
        let mut bytes = Vec::new();
        only(Box::pin(io::Cursor::new(file)), NAME).read_to_end(&mut bytes).await?;
        let mut parts = HashMap::new();
        for entry in Archive::new(&*bytes).entries()? {
            let mut entry = entry?;
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            let path = entry.path()?.display().to_string();
            assert!(parts.insert(path, text).is_none());
        }
        Ok(parts)
    }

    #[tokio::test]
    async fn an_image_only_gets_the_name_that_was_asked_for() {
        let (a, b, c) = (blob('a'), blob('b'), blob('c'));
        let blobs = [(&*a, "config"), (&*b, "layer"), (&*c, "x")];
        let names = r#"["podnest-app/svc_1:dep_1","podnest-app/other:live"],"repoTags":["evil"]"#;
        let (manifest, index) = (manifest(names), index(&["docker.io/podnest-app/other:live"]));
        let lists = [("manifest.json", &*manifest), ("index.json", &index), ("repositories", "{}")];
        let parts = read(file(&[&blobs[..], &lists].concat())).await.unwrap();
        assert_eq!(parts[&b], "layer");
        assert_eq!(parts.len(), 6, "{parts:?}");
        for list in ["manifest.json", "index.json"] {
            assert!(!parts[list].contains("other") && !parts[list].contains("evil"), "{parts:?}");
            assert!(parts[list].contains(NAME), "{parts:?}");
        }
        assert!(parts["index.json"].contains("\"docker.io/podnest-app/svc_1:dep_1\""));
    }

    #[tokio::test]
    async fn anything_else_is_refused() {
        let (a, b, c) = (blob('a'), blob('b'), blob('c'));
        let blobs = [(&*a, "config"), (&*b, "layer"), (&*c, "x")];
        let (good, one) = (manifest("[]"), index(&["a"]));
        let two_images = good.replace("}]", "},") + &good[1..];
        let (two, outside) = (index(&["a", "b"]), good.replace(&a, "../../etc/passwd"));
        let start = |manifest| [&blobs[..], &[("manifest.json", manifest)]].concat();
        read(file(&start(&good))).await.unwrap();
        for (why, parts) in [
            ("no list", blobs.to_vec()),
            ("two images", start(&two_images)),
            ("a part outside", start(&outside)),
            ("two in the index", [&start(&good)[..], &[("index.json", &*two)]].concat()),
            ("a list twice", [&start(&good)[..], &[("manifest.json", &*good)]].concat()),
            ("a list by another path", [&start(&good)[..], &[("./index.json", &*one)]].concat()),
            ("a part twice", [&start(&good)[..], &[(&*a, "again")]].concat()),
            ("an unknown file", [&start(&good)[..], &[("../x", "")]].concat()),
        ] {
            assert!(read(file(&parts)).await.is_err(), "{why}");
        }
        // Broken off in the middle of a part, and between two.
        let whole = file(&start(&good));
        assert!(read(whole[..700].to_vec()).await.is_err());
        assert!(read(whole[..1024].to_vec()).await.is_err());
    }

    #[tokio::test]
    async fn an_archive_cannot_fill_the_memory() {
        let long = |kind: EntryType, size: usize| {
            let mut file = Builder::new(Vec::new());
            let mut header = header(kind, size as u64);
            header.set_cksum();
            file.append(&header, &*vec![b'a'; size]).unwrap();
            header.set_entry_type(EntryType::Regular);
            header.set_size(0);
            header.set_cksum();
            file.append(&header, io::empty()).unwrap();
            file.into_inner().unwrap()
        };
        for kind in [EntryType::GNULongName, EntryType::GNULongLink, EntryType::XHeader] {
            assert!(each(&*long(kind, 1024), |_| Ok(())).is_ok(), "{kind:?}");
            let error = each(&*long(kind, 1024 * 1024), |_| Ok(())).unwrap_err().to_string();
            assert!(error.contains("too long"), "{kind:?}: {error}");
        }
        // The size of a file itself is no reason, also if nobody reads it.
        let big = "x".repeat(1024 * 1024);
        assert!(each(&*file(&[("a", &big), ("b", &big)]), |_| Ok(())).is_ok());

        let many = |count: usize| file(&vec![("a", ""); count]);
        assert!(each(&*many(MOST_PARTS), |_| Ok(())).is_ok());
        let error = each(&*many(MOST_PARTS + 1), |_| Ok(())).unwrap_err().to_string();
        assert!(error.contains("too many"), "{error}");
    }

    #[test]
    fn names_are_written_as_containerd_does() {
        assert_eq!(full("caddy"), "docker.io/library/caddy:latest");
        assert_eq!(full("a/b:1"), "docker.io/a/b:1");
        assert_eq!(full("localhost:5000/b"), "localhost:5000/b:latest");
        assert_eq!(tag("localhost:5000/b:2"), "2");
    }
}
