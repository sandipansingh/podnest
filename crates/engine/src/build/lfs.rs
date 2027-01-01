//! Files that a repository keeps in Git LFS. Git itself holds only a small text for each, the
//! pointer, which says what belongs there. Another server gives out the file.
//!
//! Podnest asks that server itself instead of using the `git-lfs` program, for three reasons. The
//! code may name another server, and only here is it sure that the sign-in stays away from it and
//! that it is not inside this network. The program has no limit for the size. And it is not needed
//! in Podnest's image.
//!
//! What is said here follows <https://github.com/git-lfs/git-lfs/tree/main/docs>.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    fs,
    io::Write,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::network::{Reach, Unreachable};
use reqwest::{
    Client, Method, Response,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION},
    redirect::Policy,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use url::Url;

/// What the makers of Git LFS allow for a pointer.
const LONGEST_POINTER: u64 = 1024;
const START: &str = "version https://git-lfs.github.com/spec/v1\n";
const GB: u64 = 1 << 30;
/// Of one deploy, with its submodules.
const MOST_BYTES: u64 = 2 * GB;
const MOST_FILES: usize = 20_000;
/// What stays free for the build and everything else on the disk.
const KEEP_FREE: u64 = 2 * GB;

/// GitHub allows no more in one question.
const AT_ONCE: usize = 100;
const DOWNLOADS: usize = 8;
/// Many small values in it take over ten times as much memory.
const LONGEST_ANSWER: usize = 1 << 20;
const MOST_REDIRECTS: usize = 5;
const TRIES: u32 = 3;
const TYPE: &str = "application/vnd.git-lfs+json";

/// How to go on without the files, for the end of an error.
const LEAVE_OUT: &str =
    "To deploy without some files, name them under lfs.fetchexclude in the file .lfsconfig.";

/// What belongs in the place of a pointer.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pointer {
    id: String,
    size: u64,
}

impl Pointer {
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.strip_prefix(START)?.lines();
        // Lines with "ext-" come first. They name programs that changed the file, and only these
        // could turn it back.
        let id = lines.next()?.strip_prefix("oid sha256:")?;
        let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        let size = lines.next()?.strip_prefix("size ")?.parse().ok()?;
        (id.len() == 64 && id.bytes().all(hex)).then(|| Self { id: id.to_owned(), size })
    }

    /// The one in a file. One that was added without Git LFS has none and is all there.
    pub fn read(file: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(file).ok()?;
        if !meta.is_file() || meta.len() >= LONGEST_POINTER {
            return None;
        }
        Self::parse(&fs::read_to_string(file).ok()?)
    }
}

/// The names in an answer of Git that ends each with a zero.
pub fn names(listed: &[u8]) -> impl Iterator<Item = &Path> {
    let names = listed.split(|byte| *byte == 0).filter(|name| !name.is_empty());
    names.map(|name| Path::new(OsStr::from_bytes(name)))
}

/// All that one deploy gets from Git LFS.
#[derive(Default)]
pub struct Total {
    files: usize,
    bytes: u64,
    left_out: usize,
}

impl Total {
    pub fn is_empty(&self) -> bool {
        self.files + self.left_out == 0
    }

    pub fn leave_out(&mut self, files: usize) {
        self.left_out += files;
    }

    fn add(&mut self, files: &[(PathBuf, Pointer)]) -> Result<()> {
        self.files += files.len();
        self.bytes = files.iter().fold(self.bytes, |sum, (_, file)| sum.saturating_add(file.size));
        if self.files > MOST_FILES || self.bytes > MOST_BYTES {
            return Err(refused(&format!(
                "The code has more than {} GB or {MOST_FILES} files in Git LFS, which is too much \
                 for one deploy.",
                MOST_BYTES / GB
            )));
        }
        Ok(())
    }

    /// For the log of a deploy.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = vec![];
        if self.files > 0 {
            let megabytes = self.bytes as f64 / f64::from(1 << 20);
            notes.push(format!("Got {} from Git LFS, {megabytes:.1} MB", count(self.files)));
        }
        if self.left_out > 0 {
            notes.push(format!(
                "Left out {} of Git LFS, as .lfsconfig says. The app has a short text in place of \
                 each.",
                count(self.left_out)
            ));
        }
        notes
    }
}

fn count(files: usize) -> String {
    if files == 1 { "1 file".into() } else { format!("{files} files") }
}

fn refused(why: &str) -> Error {
    Error::invalid("source", format!("{why} {LEAVE_OUT}"))
}

/// The server that has the files of one repository.
pub struct Store<'a> {
    pub home: Url,
    /// The header for signing in at `home`.
    pub login: Option<&'a Secret>,
    /// For `home`. Any other address that it names must be public.
    pub reach: Reach,
    /// Whether the code itself names it. Then there is no sign-in.
    pub named_by_code: bool,
    /// Whether the question about the files may be led to another address.
    pub follows: bool,
    /// Must not be in a message.
    pub hidden: &'a [String],
}

impl Store<'_> {
    /// Puts the files in the place of their pointers. All are inside the folder `top`. `scratch` is a
    /// folder on the same disk, for files that are not whole yet.
    pub async fn get(
        &self,
        files: Vec<(PathBuf, Pointer)>,
        top: &Path,
        scratch: &Path,
        total: &mut Total,
    ) -> Result<()> {
        total.add(&files)?;
        let needed: u64 = files.iter().map(|(_, file)| file.size).sum();
        let disk = rustix::fs::statvfs(top).internal()?;
        if disk.f_bavail.saturating_mul(disk.f_frsize) < needed + KEEP_FREE {
            return Err(Error::conflict(format!(
                "The server's disk has no room for the files in Git LFS. They need {:.1} GB, and {} \
                 GB must stay free.",
                needed as f64 / GB as f64,
                KEEP_FREE / GB
            )));
        }
        let mut wanted = BTreeMap::<_, Vec<_>>::new();
        for (path, pointer) in files {
            wanted.entry(pointer).or_default().push(path);
        }
        let wanted: Vec<_> = wanted.into_iter().collect();
        let line = Line {
            store: self,
            home: (client(self.reach)?, self.reach),
            others: (client(Reach::new(false))?, Reach::new(false)),
            top,
            scratch,
        };
        for part in wanted.chunks(AT_ONCE) {
            let (mut places, login) = line.ask(part).await?;
            let downloads: Vec<_> = part
                .iter()
                .map(|(file, paths)| line.fetch(file, paths, places.remove(&file.id), login))
                .collect();
            stream::iter(downloads).buffer_unordered(DOWNLOADS).try_collect::<()>().await?;
        }
        Ok(())
    }
}

fn client(reach: Reach) -> Result<Client> {
    let client = Client::builder()
        .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        // Each new address is checked first, and does not get the sign-in.
        .redirect(Policy::none());
    reach.guard(client).build().internal()
}

#[derive(Deserialize)]
struct Answer {
    transfer: Option<String>,
    objects: Vec<Object>,
}

#[derive(Deserialize)]
struct Object {
    oid: String,
    authenticated: Option<bool>,
    actions: Option<Actions>,
}

#[derive(Deserialize)]
struct Actions {
    download: Option<Download>,
}

#[derive(Deserialize)]
struct Download {
    href: String,
    header: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct Complaint {
    message: String,
}

/// Where a file is, and whether the server says that it needs no more sign-in.
type Place = (Download, bool);

/// What went wrong, and whether it may work the next time.
struct Failure {
    again: bool,
    error: Error,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self { again: false, error }
    }
}

/// The connections to a store and to where it keeps its files.
struct Line<'a> {
    store: &'a Store<'a>,
    home: (Client, Reach),
    others: (Client, Reach),
    top: &'a Path,
    scratch: &'a Path,
}

impl Line<'_> {
    /// Asks where these files are. Returns the sign-in too, if the server's own address answered.
    async fn ask(
        &self,
        files: &[(Pointer, Vec<PathBuf>)],
    ) -> Result<(HashMap<String, Place>, Option<&Secret>)> {
        let objects = files.iter().map(|(file, _)| file).filter(|file| file.size > 0);
        let objects: Vec<_> =
            objects.map(|file| json!({ "oid": file.id, "size": file.size })).collect();
        if objects.is_empty() {
            return Ok(Default::default());
        }
        let question = json!({
            "operation": "download", "transfers": ["basic"], "hash_algo": "sha256",
            "objects": objects,
        });
        let question = question.to_string();
        let (body, login) = again(|| self.ask_once(&question)).await?;
        let odd = || refused("The Git LFS server gave an answer that Podnest does not understand.");
        // The error of serde can quote the answer, so it is left out.
        let answer: Answer = serde_json::from_slice(&body).map_err(|_| odd())?;
        if answer.transfer.is_some_and(|transfer| transfer != "basic") {
            return Err(odd());
        }
        let places = answer.objects.into_iter().filter_map(|object| {
            let signed = object.authenticated.unwrap_or_default();
            Some((object.oid, (object.actions?.download?, signed)))
        });
        Ok((places.collect(), login))
    }

    async fn ask_once(&self, question: &str) -> Result<(Vec<u8>, Option<&Secret>), Failure> {
        let mut url = self.store.home.clone();
        url.path_segments_mut()
            .map_err(|()| refused("The address of the Git LFS server is wrong."))?
            .pop_if_empty()
            .extend(["objects", "batch"]);
        let mut login = self.store.login;
        for _ in 0..=MOST_REDIRECTS {
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT, HeaderValue::from_static(TYPE));
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(TYPE));
            if let Some(login) = login {
                headers.insert(AUTHORIZATION, secret_header(login.expose())?);
            }
            let answer = self.send(Method::POST, &url, headers, Some(question)).await?;
            let next = if self.store.follows { led_to(&url, &answer) } else { None };
            if let Some(next) = next {
                if next.origin() != url.origin() {
                    login = None;
                }
                url = next;
                continue;
            }
            if !answer.status().is_success() {
                return Err(self.explain(answer).await);
            }
            return Ok((read(answer, LONGEST_ANSWER).await?, login));
        }
        Err(refused("The Git LFS server leads from one address to the next without end.").into())
    }

    /// Gets one file and puts it everywhere it belongs.
    async fn fetch(
        &self,
        file: &Pointer,
        paths: &[PathBuf],
        place: Option<Place>,
        login: Option<&Secret>,
    ) -> Result<()> {
        let temp = match place {
            _ if file.size == 0 => NamedTempFile::new_in(self.scratch)?,
            Some(place) => again(|| self.load(file, &paths[0], &place, login)).await?,
            None => {
                let name = self.name(&paths[0]);
                return Err(refused(&format!("The Git LFS server does not have the file {name}.")));
            }
        };
        let (paths, top) = (paths.to_vec(), self.top.to_owned());
        let scratch = self.scratch.to_owned();
        let put = tokio::task::spawn_blocking(move || put(temp, &paths, &top, &scratch));
        put.await.internal()?
    }

    async fn load(
        &self,
        file: &Pointer,
        path: &Path,
        (place, signed): &Place,
        login: Option<&Secret>,
    ) -> Result<NamedTempFile, Failure> {
        let odd = || refused("The Git LFS server gave an address that Podnest cannot use.");
        let mut url = Url::parse(&place.href).map_err(|_| odd())?;
        let mut headers = HeaderMap::new();
        for (name, value) in place.header.iter().flatten() {
            let name = HeaderName::try_from(name).map_err(|_| odd())?;
            // These would change what the request is, and not only who asks.
            if !["host", "connection", "content-length", "transfer-encoding"]
                .contains(&name.as_str())
            {
                headers.insert(name, secret_header(value)?);
            }
        }
        // The server already has the sign-in, and nobody else gets it.
        let needs_login = !signed && !headers.contains_key(AUTHORIZATION);
        let own = login.filter(|_| needs_login && url.origin() == self.store.home.origin());
        if let Some(login) = own {
            headers.insert(AUTHORIZATION, secret_header(login.expose())?);
        }
        for _ in 0..=MOST_REDIRECTS {
            let answer = self.send(Method::GET, &url, headers.clone(), None).await?;
            if let Some(next) = led_to(&url, &answer) {
                if next.origin() != url.origin() {
                    headers.clear();
                } else if own.is_some() {
                    headers.remove(AUTHORIZATION);
                }
                url = next;
                continue;
            }
            let status = answer.status();
            if !status.is_success() {
                let why = format!(
                    "Could not get the file {} from Git LFS (error {}).",
                    self.name(path),
                    status.as_u16()
                );
                return Err(Failure { again: is_short(status.as_u16()), error: refused(&why) });
            }
            return self.save(file, path, answer).await;
        }
        Err(odd().into())
    }

    async fn save(
        &self,
        file: &Pointer,
        path: &Path,
        mut answer: Response,
    ) -> Result<NamedTempFile, Failure> {
        let temp = NamedTempFile::new_in(self.scratch).map_err(Error::from)?;
        let mut out = temp.reopen().map_err(Error::from)?;
        let (mut hash, mut size) = (Sha256::new(), 0);
        while let Some(piece) = answer.chunk().await.map_err(cut_off)? {
            size += piece.len() as u64;
            if size > file.size {
                break;
            }
            hash.update(&piece);
            out.write_all(&piece).map_err(Error::from)?;
        }
        if size == file.size && hex(&hash.finalize()) == file.id {
            return Ok(temp);
        }
        let why =
            format!("What the Git LFS server gave for {} is not the right file.", self.name(path));
        Err(refused(&why).into())
    }

    async fn send(
        &self,
        method: Method,
        url: &Url,
        headers: HeaderMap,
        body: Option<&str>,
    ) -> Result<Response, Failure> {
        if !matches!(url.scheme(), "https" | "http") {
            let why = "The Git LFS server gave an address that Podnest cannot use.";
            return Err(refused(why).into());
        }
        let is_home = url.origin() == self.store.home.origin();
        let (client, reach) = if is_home { &self.home } else { &self.others };
        let sent = match reach.check_url(url) {
            Err(problem) => Err(Some(problem)),
            Ok(()) => {
                let mut request = client.request(method, url.clone()).headers(headers);
                if let Some(body) = body {
                    request = request.body(body.to_owned());
                }
                request.send().await.map_err(|error| Unreachable::within(&error))
            }
        };
        sent.map_err(|problem| match problem {
            Some(Unreachable::Refused(_)) => refused(
                "The address of the files in Git LFS is in a private network or on this server. \
                 Podnest gets them from there only if it is the address of the repository itself, \
                 and only for the team that owns this install.",
            )
            .into(),
            _ => Failure {
                again: true,
                error: refused("The Git LFS server could not be reached, or did not answer."),
            },
        })
    }

    /// Why the server gave out nothing.
    async fn explain(&self, answer: Response) -> Failure {
        let status = answer.status().as_u16();
        let mut why = format!("The Git LFS server refused to give out the files (error {status}).");
        if self.store.named_by_code && matches!(status, 401 | 403 | 404) {
            why += " Its address is from the file .lfsconfig. Podnest never signs in there, because \
                    whoever can push chooses it.";
        }
        // Others could use its words to read what Podnest can reach and they cannot.
        if self.store.reach.first_team
            && let Ok(body) = read(answer, 64 << 10).await
            && let Ok(Complaint { mut message }) = serde_json::from_slice(&body)
        {
            for secret in self.store.hidden {
                message = message.replace(secret, "***");
            }
            let message: String = message.chars().filter(|c| !c.is_control()).take(300).collect();
            why += &format!(" It says: {}.", message.trim_end_matches('.'));
        }
        Failure { again: is_short(status), error: refused(&why) }
    }

    /// For a message. A name can hold anything.
    fn name(&self, path: &Path) -> String {
        format!("{:?}", path.strip_prefix(self.top).unwrap_or(path))
    }
}

/// Does something up to three times, if the reason may be gone soon.
async fn again<T, F: Future<Output = Result<T, Failure>>>(work: impl Fn() -> F) -> Result<T> {
    let mut tries = 1;
    loop {
        match work().await {
            Err(failure) if failure.again && tries < TRIES => {
                tokio::time::sleep(Duration::from_secs(tries.into())).await;
                tries += 1;
            }
            done => return done.map_err(|failure| failure.error),
        }
    }
}

fn is_short(status: u16) -> bool {
    matches!(status, 429 | 500 | 502..=504)
}

fn cut_off(_: reqwest::Error) -> Failure {
    Failure {
        again: true,
        error: refused("The Git LFS server stopped in the middle of an answer."),
    }
}

fn secret_header(value: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::try_from(value)
        .map_err(|_| refused("The Git LFS server asks for a header that Podnest cannot send."))?;
    value.set_sensitive(true);
    Ok(value)
}

fn led_to(from: &Url, answer: &Response) -> Option<Url> {
    if !matches!(answer.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    from.join(answer.headers().get(LOCATION)?.to_str().ok()?).ok()
}

async fn read(mut answer: Response, most: usize) -> Result<Vec<u8>, Failure> {
    let mut body = vec![];
    while let Some(piece) = answer.chunk().await.map_err(cut_off)? {
        if body.len() + piece.len() > most {
            return Err(refused("The answer of the Git LFS server is too long.").into());
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Puts a file in the place of each pointer. It replaces them, so it never writes through a link.
fn put(temp: NamedTempFile, paths: &[PathBuf], top: &Path, scratch: &Path) -> Result<()> {
    let real_top = top.canonicalize()?;
    let mut temp = Some(temp);
    for (left, path) in (0..paths.len()).rev().zip(paths) {
        // Git put no file behind a link, and nothing else was here since. This makes sure.
        let folder = path.parent().unwrap_or(top);
        let inside = folder.strip_prefix(top).internal()?;
        let meta = fs::symlink_metadata(path)?;
        if folder.canonicalize()? != real_top.join(inside) || !meta.is_file() {
            return Err(refused("The place of a file in Git LFS cannot be used."));
        }
        let file = if left == 0 { temp.take() } else { None };
        let file = match (file, &temp) {
            (Some(file), _) => file,
            (None, Some(first)) => {
                let copy = NamedTempFile::new_in(scratch)?;
                fs::copy(first.path(), copy.path())?;
                copy
            }
            (None, None) => break,
        };
        let mode = if meta.permissions().mode() & 0o100 == 0 { 0o644 } else { 0o755 };
        file.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
        file.persist(path).internal()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_pointer_counts() {
        let id = "0123456789abcdef".repeat(4);
        let good = format!("{START}oid sha256:{id}\nsize 12\n");
        assert_eq!(Pointer::parse(&good), Some(Pointer { id: id.clone(), size: 12 }));
        for wrong in [
            good.replace("spec/v1", "spec/v2"),
            good.replace("sha256", "md5"),
            good.replace("0123", "../.."),
            good.replace("0123", "ABCD"),
            good.replace("0123", "012"),
            good.replace("size 12", "size -1"),
            good.replace("size 12\n", ""),
            good.replace("oid", &format!("ext-0-x sha256:{id}\noid")),
            String::new(),
        ] {
            assert_eq!(Pointer::parse(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_file_never_goes_through_a_link() {
        let (top, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, away) = (top.path(), outside.path());
        fs::write(away.join("a"), "outside").unwrap();
        std::os::unix::fs::symlink(away, root.join("folder")).unwrap();
        std::os::unix::fs::symlink(away.join("a"), root.join("file")).unwrap();
        for path in ["folder/a", "file"] {
            let temp = NamedTempFile::new_in(root).unwrap();
            assert!(put(temp, &[root.join(path)], root, root).is_err(), "{path}");
        }
        assert_eq!(fs::read_to_string(away.join("a")).unwrap(), "outside");
    }
}
