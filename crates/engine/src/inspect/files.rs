//! The files in a volume.

use std::pin::Pin;

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use podnest_actions::areas::inspect::FilePath;
use podnest_core::{Error, Result, new_id};
use serde::{Deserialize, Serialize};
use tokio_util::io::ReaderStream;

use super::{Inspect, Refusal, helper::Helper};
use crate::host::{ExecOutput, Host};

/// More would only make the page slow.
const MOST_ENTRIES: usize = 10_000;

/// Goes to the folder `$1` and makes sure that no link led out of the volume. After that, only
/// names in the current folder are used, so swapping a folder for a link later changes nothing.
const ENTER: &str = r#"
cd -P -- "/volume/$1" 2>/dev/null || exit 41
case "$(pwd -P)/" in /volume/*) ;; *) exit 42 ;; esac
f="./$2"
"#;
/// A name cannot hold a slash, so a line that starts with one is always the next file.
const LIST: &str = r#"
find . -mindepth 1 -maxdepth 1 -exec stat -c '/%f %s %Y %n' {} + 2>/dev/null
exit 0"#;
const CHECK: &str = r#"
[ -L "$f" ] && exit 43
[ -e "$f" ] || exit 44
[ -d "$f" ] && exit 45
[ -f "$f" ] || exit 46
"#;
const READ: &str = r#"exec cat "$f""#;
/// `$3` is the size and `$4` a free name. The file changes in one step, so an app never sees half
/// of it. It keeps its owner and rights, and a new one belongs to the owner of its folder.
const WRITE: &str = r#"
[ -L "$f" ] && exit 43
[ -d "$f" ] && exit 45
[ -e "$f" ] && ! [ -f "$f" ] && exit 46
t="./$4"
trap 'rm -f "$t"' EXIT
umask 077
set -C
cat > "$t" || exit 47
[ "$(stat -c %s "$t")" = "$3" ] || exit 47
like=. mode=644
[ -f "$f" ] && like="$f" mode="$(printf %o "$((0$(stat -c %a "$f") & 0777))")"
chown -h "$(stat -c %u:%g "$like")" "$t" && chmod "$mode" "$t" && mv -f -T "$t" "$f" || exit 47"#;
const DELETE: &str = r#"
[ -e "$f" ] || [ -L "$f" ] || exit 44
rm -rf "$f" || exit 47"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// `file`, `folder`, `link` or `other`.
    pub kind: String,
    pub size_bytes: i64,
    /// In milliseconds.
    pub changed_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Files {
    pub items: Vec<Entry>,
    /// `false` if the folder holds more than can be shown.
    pub complete: bool,
}

#[derive(Deserialize)]
pub(super) struct Wanted {
    volume: String,
    environment_id: String,
    #[serde(default)]
    path: String,
}

/// The exit codes of the scripts, in words.
fn check(output: &ExecOutput) -> Result<()> {
    Err(match output.exit_code {
        0 => return Ok(()),
        41 => Error::not_found("folder"),
        42 => Error::conflict("This folder is a link that leads out of the volume."),
        43 => Error::conflict("This is a link. Open the file it leads to instead."),
        44 => Error::not_found("file"),
        45 => Error::conflict("This is a folder, not a file."),
        46 => Error::conflict("This is not a normal file, so it cannot be opened."),
        code => {
            let reason = String::from_utf8_lossy(&output.err).trim().to_owned();
            tracing::warn!("a script for files ended with {code}: {reason}");
            Error::conflict("The server could not do this. Its disk may be full.")
        }
    })
}

/// The script, and the folder and name as its first two values.
fn at<'a>(work: &str, path: &'a FilePath) -> (String, &'a str, &'a str) {
    let (folder, name) = path.split();
    (format!("{ENTER}{work}"), folder, name)
}

pub async fn list(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
    Query(wanted): Query<Wanted>,
) -> Result<Json<Files>, Refusal> {
    let _turn = inspect.helpers.acquire().await.map_err(anyhow::Error::from)?;
    let folder = FilePath::folder(&wanted.path)?;
    let folder = folder.as_ref().map_or("", FilePath::as_str);
    let host = inspect.servers.host(&server).await?;
    let helper = Helper::start(&*host, &wanted.volume, &wanted.environment_id, false).await?;
    let (output, whole) = helper.run(&format!("{ENTER}{LIST}"), &[folder, ""], None).await?;
    if whole {
        check(&output)?;
    }
    let mut items = read_list(&String::from_utf8_lossy(&output.out), whole);
    let complete = whole && items.len() <= MOST_ENTRIES;
    items.truncate(MOST_ENTRIES);
    Ok(Json(Files { items, complete }))
}

/// Each file is `/<type and rights in hex> <size> <seconds> ./<name>`, and a name can hold anything
/// but a slash, also a new line. Without `whole`, the last one may be cut.
fn read_list(text: &str, whole: bool) -> Vec<Entry> {
    let Some(text) = text.strip_prefix('/') else { return Vec::new() };
    let text = text.strip_suffix('\n').unwrap_or(text);
    let mut files: Vec<&str> = text.split("\n/").collect();
    if !whole {
        files.pop();
    }
    let read = |file: &str| {
        let mut parts = file.splitn(4, ' ');
        let mode = u32::from_str_radix(parts.next()?, 16).ok()?;
        let size_bytes = parts.next()?.parse().ok()?;
        let changed_at = parts.next()?.parse::<i64>().ok()?.saturating_mul(1000);
        let name = parts.next()?.strip_prefix("./")?.to_owned();
        let kind = match mode & 0o170_000 {
            0o100_000 => "file",
            0o040_000 => "folder",
            0o120_000 => "link",
            _ => "other",
        };
        Some(Entry { name, kind: kind.to_owned(), size_bytes, changed_at })
    };
    let mut entries: Vec<_> = files.into_iter().filter_map(read).collect();
    entries.sort_by(|a, b| (a.kind != "folder", &a.name).cmp(&(b.kind != "folder", &b.name)));
    entries
}

/// The content as it is. If reading fails halfway, the answer is cut off.
pub async fn read(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
    Query(wanted): Query<Wanted>,
) -> Result<Response, Refusal> {
    let turn = inspect.helpers.clone().acquire_owned().await.map_err(anyhow::Error::from)?;
    let path = FilePath::parse(&wanted.path)?;
    let host = inspect.servers.host(&server).await?;
    let helper = Helper::start(&*host, &wanted.volume, &wanted.environment_id, false).await?;
    let (script, folder, name) = at(&format!("{CHECK}\nexit 0"), &path);
    // Asked first, because the answer has begun once there is content.
    check(&helper.run(&script, &[folder, name], None).await?.0)?;

    let (script, ..) = at(&format!("{CHECK}{READ}"), &path);
    let content = helper.start_script(&script, &[folder, name], false).await?.into_read(None);
    type Parts = Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>;
    let content: Parts = Box::pin(ReaderStream::with_capacity(content, 64 * 1024));
    // The helper and the way to its server stay until the last byte.
    let keep = (content, helper, host, turn);
    let content = stream::try_unfold(keep, async |mut keep| {
        Ok::<_, std::io::Error>(keep.0.try_next().await?.map(|part| (part, keep)))
    });
    let content = content.take_until(inspect.stop.clone().cancelled_owned());
    let kind = [(header::CONTENT_TYPE, "application/octet-stream")];
    Ok((kind, Body::from_stream(content)).into_response())
}

pub(super) async fn write(
    host: &dyn Host,
    (volume, environment_id): (&str, &str),
    path: &FilePath,
    content: &[u8],
) -> Result<()> {
    let helper = Helper::start(host, volume, environment_id, true).await?;
    let (script, folder, name) = at(WRITE, path);
    let (size, free) = (content.len().to_string(), format!(".{}", new_id("podnest")));
    let values = [folder, name, &size, &free];
    check(&helper.run(&script, &values, Some(content)).await?.0)
}

/// `Error::NotFound` if there is no such file.
pub(super) async fn delete(
    host: &dyn Host,
    (volume, environment_id): (&str, &str),
    path: &FilePath,
) -> Result<()> {
    let helper = Helper::start(host, volume, environment_id, true).await?;
    let (script, folder, name) = at(DELETE, path);
    check(&helper.run(&script, &[folder, name], None).await?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_survives_strange_names() {
        let text =
            "/81a4 5 100 ./b\n/41ed 4096 100 ./z\n/a1ff 3 1 ./a b\n81a4 5 100 ./x\n/11a4 0 1 ./p\n";
        let read = read_list(text, true);
        let short: Vec<_> = read.iter().map(|file| (&*file.name, &*file.kind)).collect();
        let odd = "a b\n81a4 5 100 ./x";
        assert_eq!(short, [("z", "folder"), (odd, "link"), ("b", "file"), ("p", "other")]);
        assert_eq!((read[2].size_bytes, read[2].changed_at), (5, 100_000));
        assert_eq!(read_list(text, false).len(), 3);
        assert!(read_list("", true).is_empty());
    }
}
