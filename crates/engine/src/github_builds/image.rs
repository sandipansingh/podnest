//! Looks at an image from outside before Docker gets it.
//!
//! An image file can name itself. Docker would believe it, so the file could take the place of
//! another team's app, or of an image that Podnest itself uses. So only the parts of the one image
//! are passed on, under the name that Podnest chose.

use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use flate2::bufread::GzDecoder;
use podnest_core::{Error, OrInternal, Result};
use serde::Deserialize;
use serde_json::json;
use tar::{Archive, Builder, EntryType, Header};
use tokio_util::io::SyncIoBridge;

use crate::{build::output::port_of_config, host::Host};

const MB: u64 = 1024 * 1024;
/// Of the unpacked file. A small one can hold an endless number of zeros.
const LARGEST: u64 = 20 * 1024 * MB;
const LARGEST_TEXT: u64 = 4 * MB;
const MOST_LAYERS: usize = 500;

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "Config")]
    config: String,
    #[serde(rename = "Layers")]
    layers: Vec<String>,
}

fn wrong(why: &str) -> Error {
    Error::conflict(format!("The image from GitHub cannot be used. {why}"))
}

fn damaged(error: io::Error) -> Error {
    tracing::debug!(%error, "an image from GitHub could not be read");
    wrong("The file is damaged or too large.")
}

type Content = io::Take<GzDecoder<BufReader<File>>>;

fn open(file: &Path) -> Result<Archive<Content>> {
    let zip = GzDecoder::new(BufReader::new(File::open(file)?));
    // One that is cut off here ends in the middle of an entry, which is an error.
    Ok(Archive::new(zip.take(LARGEST)))
}

/// Reads one small file of the archive.
fn read(file: &Path, wanted: &str) -> Result<Vec<u8>> {
    for entry in open(file)?.entries().map_err(damaged)? {
        let entry = entry.map_err(damaged)?;
        if entry.path_bytes() != wanted.as_bytes() {
            continue;
        }
        if entry.size() > LARGEST_TEXT || entry.header().entry_type() != EntryType::Regular {
            break;
        }
        let mut text = Vec::new();
        entry.take(LARGEST_TEXT).read_to_end(&mut text).map_err(damaged)?;
        return Ok(text);
    }
    Err(wrong(&format!("It has no {wanted}.")))
}

fn manifest(file: &Path) -> Result<Manifest> {
    let list = serde_json::from_slice::<Vec<Manifest>>(&read(file, "manifest.json")?);
    let list = list.map_err(|_| wrong("Its list of parts is not valid."))?;
    let [manifest]: [Manifest; 1] =
        list.try_into().map_err(|_| wrong("The file must hold exactly one image."))?;
    let plain = |name: &String| {
        name != "manifest.json"
            && name.len() <= 200
            && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
    };
    if manifest.layers.len() > MOST_LAYERS
        || !manifest.layers.iter().chain([&manifest.config]).all(plain)
    {
        return Err(wrong("Its list of parts is not valid."));
    }
    Ok(manifest)
}

/// Writes a new archive that holds only the parts of the image, and one name.
fn rewrite(file: &Path, manifest: &Manifest, name: &str, to: impl Write) -> Result<()> {
    let mut out = Builder::new(to);
    let header = |size| {
        let mut header = Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(size);
        header
    };
    let list = json!([{
        "Config": manifest.config, "RepoTags": [name], "Layers": manifest.layers,
    }]);
    let list = list.to_string();
    out.append_data(&mut header(list.len() as u64), "manifest.json", list.as_bytes()).internal()?;
    // Two layers with the same content are one file.
    let mut missing: HashSet<&[u8]> =
        manifest.layers.iter().chain([&manifest.config]).map(|name| name.as_bytes()).collect();
    for entry in open(file)?.entries().map_err(damaged)? {
        let entry = entry.map_err(damaged)?;
        let path = entry.path_bytes().into_owned();
        if entry.header().entry_type() == EntryType::Regular && missing.remove(&path[..]) {
            let path = String::from_utf8_lossy(&path).into_owned();
            let size = entry.size();
            out.append_data(&mut header(size), path, entry).map_err(damaged)?;
        }
    }
    if !missing.is_empty() {
        return Err(wrong("Parts of it are missing."));
    }
    out.into_inner().and_then(|mut to| to.flush()).internal()
}

pub(super) async fn load(host: &dyn Host, file: PathBuf, name: &str) -> Result<Option<u16>> {
    let (reader, writer) = tokio::io::duplex(256 * 1024);
    let first = file.clone();
    let looked = tokio::task::spawn_blocking(move || {
        let manifest = manifest(&first)?;
        let port = port_of_config(&read(&first, &manifest.config)?);
        Ok::<_, Error>((manifest, port))
    });
    let (manifest, port) = looked.await.internal()??;
    let name = name.to_owned();
    let write = tokio::task::spawn_blocking(move || {
        rewrite(&file, &manifest, &name, SyncIoBridge::new(writer))
    });
    let loaded = host.load_image(Box::pin(reader)).await;
    // The reason of the writer is the better one: Docker only sees that the file ended early.
    write.await.internal()??;
    loaded?;
    Ok(port)
}

/// Does the same in memory.
#[cfg(test)]
pub(super) fn rewritten(file: &Path, name: &str) -> Result<(Vec<u8>, Option<u16>)> {
    let manifest = manifest(file)?;
    let port = port_of_config(&read(file, &manifest.config)?);
    let mut out = Vec::new();
    rewrite(file, &manifest, name, &mut out)?;
    Ok((out, port))
}
