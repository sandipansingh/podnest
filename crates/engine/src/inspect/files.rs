//! The files in a volume.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use podnest_actions::areas::inspect::{FilePath, LARGEST_UPLOAD};
use podnest_core::{Error, Result, new_id};
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use super::{Inspect, Refusal, helper::Helper};
use crate::host::{ExecOutput, Host, RESERVED_BYTES};

/// More would only make the page slow.
const MOST_ENTRIES: usize = 10_000;
/// How long the sender of a file may be silent.
const SILENCE: Duration = Duration::from_secs(60);
/// What is not there by then counts as broken off.
const LONGEST_UPLOAD: Duration = Duration::from_secs(50 * 60);
/// What the script gets after that to remove its half. Together, this is less than a helper lives.
const TO_TIDY: Duration = Duration::from_secs(5 * 60);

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
/// It belongs to the owner of the folder it is in. `$3` says that an earlier try may have made it.
const MAKE_FOLDER: &str = r#"
[ "$3" = again ] && [ -d "$f" ] && ! [ -L "$f" ] && exit 0
{ [ -e "$f" ] || [ -L "$f" ]; } && exit 48
umask 022
mkdir "$f" && chown -h "$(stat -c %u:%g .)" "$f" || exit 47"#;
/// `$3` is the new name, in the same folder, and `$4` is like the `$3` of a new folder.
const RENAME: &str = r#"
there() { [ -e "$1" ] || [ -L "$1" ]; }
t="./$3"
if ! there "$f"; then
    [ "$4" = again ] && there "$t" && exit 0
    exit 44
fi
there "$t" && exit 48
mv -n -T "$f" "$t" || exit 47
there "$f" && exit 48
exit 0"#;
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
        48 => Error::conflict("There is already something with this name."),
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
    let turn = inspect.downloads.take(&wanted.environment_id)?;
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

/// The body as it comes. It ends early if the sender is silent, if all of it takes longer than
/// `longest`, or with `stop`. `broke_off` says so then.
fn arriving(
    body: Body,
    stop: CancellationToken,
    longest: Duration,
    broke_off: Arc<AtomicBool>,
) -> impl Stream<Item = io::Result<Bytes>> + Send {
    let parts = body.into_data_stream().map_err(io::Error::other);
    let parts = stream::try_unfold(parts, async |mut parts| {
        let silent = |_| io::Error::from(io::ErrorKind::TimedOut);
        let part = timeout(SILENCE, parts.try_next()).await.map_err(silent)??;
        Ok::<_, io::Error>(part.map(|part| (part, parts)))
    });
    let noted = broke_off.clone();
    let end = async move {
        tokio::select! {
            () = stop.cancelled() => {}
            () = sleep(longest) => {}
        }
        noted.store(true, Ordering::Relaxed);
    };
    parts.take_until(Box::pin(end)).inspect_err(move |_| broke_off.store(true, Ordering::Relaxed))
}

#[derive(Deserialize)]
pub(super) struct Sent {
    #[serde(flatten)]
    at: Wanted,
    size_bytes: u64,
}

/// Writes the body into a file as it comes. `web` has asked for the permission and written it down.
pub async fn upload(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
    Query(Sent { at: wanted, size_bytes }): Query<Sent>,
    body: Body,
) -> Result<(), Refusal> {
    let turn = inspect.uploads.take(&wanted.environment_id)?;
    let path = FilePath::parse(&wanted.path)?;
    if size_bytes > LARGEST_UPLOAD {
        return Err(Error::invalid("file", "The file is too large.").into());
    }
    let host = inspect.servers.host(&server).await?;
    // The live apps and databases must not run out of space.
    if host.disk().await?.free_bytes < RESERVED_BYTES + size_bytes {
        return Err(Error::conflict("The server has too little free disk space for it.").into());
    }
    // In a task of its own, because nobody waits any more when the sender goes away, and the script
    // still has to remove the half of the file.
    let work = tokio::spawn(async move {
        let _turn = turn;
        let broke_off = Arc::new(AtomicBool::new(false));
        let parts = arriving(body, inspect.stop.clone(), LONGEST_UPLOAD, broke_off.clone());
        let mut content = StreamReader::new(Box::pin(parts));
        let helper = Helper::start(&*host, &wanted.volume, &wanted.environment_id, true).await?;
        let (script, folder, name) = at(WRITE, &path);
        let (size, free) = (size_bytes.to_string(), format!(".{}", new_id("podnest")));
        let values = [folder, name, &size, &free];
        let longest = LONGEST_UPLOAD + TO_TIDY;
        let done = helper.run_with(&script, &values, Some(&mut content), longest).await;
        if broke_off.load(Ordering::Relaxed) {
            return Err(Error::conflict("The upload broke off. Please send it again."));
        }
        check(&done?.0)
    });
    Ok(work.await.map_err(anyhow::Error::from)??)
}

pub(super) async fn make_folder(
    host: &dyn Host,
    (volume, environment_id): (&str, &str),
    path: &FilePath,
    again: bool,
) -> Result<()> {
    let helper = Helper::start(host, volume, environment_id, true).await?;
    let (script, folder, name) = at(MAKE_FOLDER, path);
    let again = if again { "again" } else { "" };
    check(&helper.run(&script, &[folder, name, again], None).await?.0)
}

/// `to` is a name in the same folder.
pub(super) async fn rename(
    host: &dyn Host,
    (volume, environment_id): (&str, &str),
    path: &FilePath,
    to: &FilePath,
    again: bool,
) -> Result<()> {
    let helper = Helper::start(host, volume, environment_id, true).await?;
    let (script, folder, name) = at(RENAME, path);
    let (to, again) = (to.split().1, if again { "again" } else { "" });
    check(&helper.run(&script, &[folder, name, to, again], None).await?.0)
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

    #[tokio::test]
    async fn an_upload_that_takes_too_long_ends_before_its_helper() {
        assert!(LONGEST_UPLOAD + TO_TIDY < super::super::helper::LIVES);
        let ends = async |more: bool, stopped: bool, longest: u64| {
            let (broke_off, stop) = (Arc::new(AtomicBool::new(false)), CancellationToken::new());
            if stopped {
                stop.cancel();
            }
            let part = stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"a"))]);
            let body = if more {
                Body::from_stream(part.chain(stream::pending()))
            } else {
                Body::from_stream(part)
            };
            let longest = Duration::from_millis(longest);
            let parts = arriving(body, stop, longest, broke_off.clone()).collect::<Vec<_>>();
            timeout(Duration::from_secs(20), parts).await.expect("it goes on");
            broke_off.load(Ordering::Relaxed)
        };
        assert!(ends(true, false, 50).await);
        assert!(ends(true, true, 60_000).await);
        assert!(!ends(false, false, 60_000).await);
    }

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
