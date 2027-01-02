//! A folder on a WebDAV server (RFC 4918), such as Nextcloud, ownCloud or a NAS.

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use percent_encoding::percent_decode_str;
use podnest_core::{Error, Result, Secret};
use reqwest::{Body, Method, RequestBuilder, StatusCode};
use serde::{Deserialize, de::IgnoredAny};
use tokio::time::{sleep, timeout};
use tokio_util::io::{ReaderStream, StreamReader};
use url::Url;

use super::{BackupStore, BoxRead, StoredFile, check_name};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, trust},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn BackupStore> {
        id: "webdav",
        name: "WebDAV",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Folder address",
                "The WebDAV address of a folder that is already there. In Nextcloud it looks like \
                 https://cloud.example.com/remote.php/dav/files/NAME/backups.",
            ),
            Field::text("username", "User name", "Leave it empty if the server asks for none.")
                .optional(),
            Field::secret(
                "password",
                "Password",
                "If your account uses two-factor sign-in, make an app password for Podnest.",
            )
            .optional(),
            Field::text(
                trust::FIELD,
                "Certificate",
                "Only if the server uses a certificate of its own. Paste it here, or the one of the \
                 authority that signed it. It starts with -----BEGIN CERTIFICATE-----.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(WebDav::new(settings)?)),
    }
}

/// A file has this ending until it is complete. Nextcloud refuses `.part`.
const PART: &str = ".unfinished";
/// A transfer may take this long as a whole. One that stands still ends after `patience`.
const TRANSFER_TIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

struct WebDav {
    http: Http,
    folder: Url,
    login: Option<(String, Secret)>,
    patience: Duration,
}

impl WebDav {
    fn new(settings: Settings) -> Result<Self> {
        let mut folder = settings.url("url")?;
        if !folder.username().is_empty() || folder.password().is_some() {
            let message = "Enter the user name and password in their own fields.";
            return Err(Error::invalid("url", message));
        }
        folder.set_query(None);
        folder.set_fragment(None);
        let login = settings.optional("username").map(|username| {
            let password = settings.optional("password").unwrap_or_else(|| Secret::from(""));
            (username.expose().trim().to_owned(), password)
        });
        let http = Http::trusting("The WebDAV server", &settings)?;
        Ok(Self { http, folder: as_folder(folder), login, patience: Duration::from_secs(600) })
    }

    /// Where the file is, and where it is until it is complete.
    fn urls(&self, name: &str) -> Result<(Url, Url)> {
        check_name(name)?;
        if name.ends_with(PART) {
            return Err(Error::invalid("name", "This backup name is not allowed."));
        }
        let url = |name: &str| join(&self.folder, name.split('/'));
        Ok((url(name)?, url(&format!("{name}{PART}"))?))
    }

    fn request(&self, method: &str, url: &Url) -> RequestBuilder {
        let method = Method::from_bytes(method.as_bytes()).expect("a valid method");
        let request = self.http.request(method, url.clone());
        match &self.login {
            Some((username, password)) => request.basic_auth(username, Some(password.expose())),
            None => request,
        }
    }

    /// Asks about a file or folder, and also about what is in the folder if `depth` is "1".
    async fn ask(&self, url: &Url, depth: &str) -> Result<Vec<Item>> {
        const QUESTION: &str = r#"<?xml version="1.0" encoding="utf-8"?>
            <propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/><getlastmodified/></prop></propfind>"#;
        let request = self
            .request("PROPFIND", url)
            .header("depth", depth)
            .header("content-type", "application/xml; charset=utf-8")
            .timeout(self.patience)
            .body(QUESTION);
        let answer = self.http.send(request).await?;
        let status = answer.status();
        let text = self.http.text(answer).await?;
        // Any web page would otherwise look like an empty folder.
        let items = (status == StatusCode::MULTI_STATUS).then(|| read_items(&self.folder, &text));
        items.flatten().ok_or_else(|| self.confusing())
    }

    fn confusing(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand. Is this its address?")
    }

    /// `None` if nothing is there.
    async fn find(&self, url: &Url) -> Result<Option<Item>> {
        match self.ask(url, "0").await {
            Ok(items) => Ok(items.into_iter().next()),
            Err(Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The folder is never made here, because a wrong address would then go unnoticed.
    async fn check_folder(&self) -> Result<()> {
        match self.find(&self.folder).await? {
            Some(found) if found.is_folder => Ok(()),
            _ => Err(gone()),
        }
    }

    /// Makes the folders that a name has in it.
    async fn make_folders(&self, name: &str) -> Result<()> {
        for (end, _) in name.match_indices('/') {
            let folder = as_folder(join(&self.folder, name[..end].split('/'))?);
            if self.find(&folder).await?.is_some() {
                continue;
            }
            if let Err(error) = self.http.send(self.request("MKCOL", &folder)).await {
                // Another backup can have made it just now.
                if self.find(&folder).await?.is_none() {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn upload(&self, url: &Url, data: BoxRead) -> Result<u64> {
        let sent = Arc::new(AtomicU64::new(0));
        let broken = Arc::new(Mutex::new(None));
        let pieces = ReaderStream::with_capacity(data, 64 * 1024).map({
            let (sent, broken) = (sent.clone(), broken.clone());
            move |piece| {
                piece
                    .inspect(|piece| {
                        sent.fetch_add(piece.len() as u64, Ordering::Relaxed);
                    })
                    .map_err(|error| {
                        // Kept, because the error of the request would not say it.
                        *broken.lock().unwrap() = Some(error);
                        io::ErrorKind::BrokenPipe
                    })
                    .map_err(io::Error::from)
            }
        });
        let request =
            self.request("PUT", url).timeout(TRANSFER_TIME).body(Body::wrap_stream(pieces));
        let result = tokio::select! {
            result = self.http.send(request) => result,
            () = stands_still(&sent, self.patience) => Err(Error::conflict(
                "The upload to the WebDAV server stood still for too long.",
            )),
        };
        if let Some(error) = broken.lock().unwrap().take() {
            return Err(error.into());
        }
        result?;

        // The size could not be sent ahead, and some servers then save an empty file.
        let sent = sent.load(Ordering::Relaxed);
        if self.find(url).await?.and_then(|saved| saved.size) != Some(sent) {
            return Err(self.http.error(
                "did not save the whole backup. It may not accept uploads of unknown size.",
            ));
        }
        Ok(sent)
    }

    /// Gives a complete upload its name, and replaces an older one in the same step.
    async fn finish(&self, part: &Url, url: &Url) -> Result<()> {
        let request = self
            .request("MOVE", part)
            .header("destination", url.as_str())
            .header("overwrite", "T")
            // Some servers copy the file for this.
            .timeout(self.patience);
        let answer = self.http.send(request).await?;
        if answer.status() == StatusCode::MULTI_STATUS {
            return Err(self.http.error("could not give the backup its name."));
        }
        Ok(())
    }

    async fn delete(&self, url: &Url) -> Result<()> {
        match self.http.send(self.request("DELETE", url)).await {
            Ok(answer) if answer.status() == StatusCode::MULTI_STATUS => {
                Err(self.http.error("could not remove the backup."))
            }
            Ok(_) | Err(Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn gone() -> Error {
    Error::invalid("url", "The backup folder is not there.")
}

/// Ends when nothing was sent for a while.
async fn stands_still(sent: &AtomicU64, patience: Duration) {
    let mut before = 0;
    loop {
        sleep(patience).await;
        let now = sent.load(Ordering::Relaxed);
        if now == before {
            return;
        }
        before = now;
    }
}

/// Without the last `/`, some servers answer with a redirect.
fn as_folder(mut url: Url) -> Url {
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().push("");
    }
    url
}

/// The parts of a path as plain text, so that servers may write it in different ways.
fn parts(url: &Url) -> Vec<String> {
    let parts = url.path_segments().into_iter().flatten().filter(|part| !part.is_empty());
    parts.map(|part| percent_decode_str(part).decode_utf8_lossy().into_owned()).collect()
}

/// A file or folder on the server.
struct Item {
    path: Vec<String>,
    is_folder: bool,
    size: Option<u64>,
    modified_ms: Option<i64>,
}

// The answer to PROPFIND. The names are matched without their namespace.

#[derive(Deserialize)]
struct MultiStatus {
    response: Vec<Response>,
}

#[derive(Deserialize)]
struct Response {
    href: String,
    #[serde(default)]
    propstat: Vec<PropStat>,
}

/// There is one for each status, so what a server does not know comes in its own.
#[derive(Deserialize)]
struct PropStat {
    prop: Prop,
}

#[derive(Deserialize)]
struct Prop {
    resourcetype: Option<ResourceType>,
    getcontentlength: Option<String>,
    getlastmodified: Option<String>,
}

#[derive(Deserialize)]
struct ResourceType {
    /// An empty element would be `None` in an `Option`.
    #[serde(default)]
    collection: Vec<IgnoredAny>,
}

fn read_items(base: &Url, xml: &str) -> Option<Vec<Item>> {
    let answer: MultiStatus = quick_xml::de::from_str(xml).ok()?;
    let read = |response: Response| {
        let mut item = Item {
            path: parts(&base.join(response.href.trim()).ok()?),
            is_folder: false,
            size: None,
            modified_ms: None,
        };
        for PropStat { prop } in response.propstat {
            item.is_folder |= prop.resourcetype.is_some_and(|kind| !kind.collection.is_empty());
            item.size = item.size.or(prop.getcontentlength.and_then(|n| n.trim().parse().ok()));
            item.modified_ms = item.modified_ms.or(prop.getlastmodified.and_then(|date| {
                let date = httpdate::parse_http_date(date.trim()).ok()?;
                Some(date.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
            }));
        }
        Some(item)
    };
    answer.response.into_iter().map(read).collect()
}

#[async_trait]
impl BackupStore for WebDav {
    async fn put(&self, name: &str, data: BoxRead) -> Result<u64> {
        let (url, part) = self.urls(name)?;
        self.check_folder().await?;
        self.make_folders(name).await?;
        let result = async {
            let size = self.upload(&part, data).await?;
            self.finish(&part, &url).await?;
            Ok(size)
        }
        .await;
        if result.is_err() {
            // If this fails too, `list` still leaves the file out.
            self.delete(&part).await.ok();
        }
        result
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        let (url, _) = self.urls(name)?;
        let request = self.request("GET", &url).timeout(TRANSFER_TIME);
        let answer = match timeout(self.patience, self.http.send(request)).await {
            Ok(Err(Error::NotFound { .. })) => return Err(Error::not_found("backup")),
            Ok(answer) => answer?,
            Err(_) => return Err(self.http.error("did not answer in time.")),
        };
        let patience = self.patience;
        let pieces = stream::try_unfold(answer, move |mut answer| async move {
            let piece = timeout(patience, answer.chunk()).await?;
            // The error of the request could hold the address, so it is left out.
            let piece = piece.map_err(|_| io::Error::other("the download was cut off"))?;
            Ok::<_, io::Error>(piece.map(|piece| (piece, answer)))
        });
        Ok(Box::pin(StreamReader::new(Box::pin(pieces))))
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let (url, part) = self.urls(name)?;
        self.delete(&url).await?;
        self.delete(&part).await
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        self.check_folder().await?;
        let root = parts(&self.folder);
        let mut found = Vec::new();
        let mut folders = vec![self.folder.clone()];
        let mut asked = 0;
        while let Some(folder) = folders.pop() {
            asked += 1;
            self.http.check_length(asked, found.len() + folders.len())?;
            let parent = parts(&folder);
            for item in self.ask(&folder, "1").await? {
                if item.path == parent {
                    continue;
                }
                let Some((name, before)) = item.path.split_last() else {
                    return Err(self.confusing());
                };
                if before != parent {
                    return Err(self.confusing());
                }
                // Files that Podnest did not put there can have any name, and are left out.
                if check_name(name).is_err() || name.ends_with(PART) {
                    continue;
                }
                if item.is_folder {
                    folders.push(as_folder(join(&folder, [name.as_str()])?));
                    continue;
                }
                let (Some(size), Some(modified_ms)) = (item.size, item.modified_ms) else {
                    return Err(self.http.error("does not tell the size and time of its files."));
                };
                found.push(StoredFile {
                    name: item.path[root.len()..].join("/"),
                    size,
                    modified_ms,
                });
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fmt::Write,
        io,
        sync::{Arc, Mutex},
        time::SystemTime,
    };

    use futures_util::StreamExt;
    use podnest_core::Secret;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

    use super::*;
    use crate::open;

    /// A WebDAV server with the folder `/dav/my backups/`. A folder's path ends with `/`.
    #[derive(Clone)]
    struct StandIn {
        files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        /// How many bytes it keeps of an upload, while it says that all is well.
        keeps: usize,
        /// Answers every change of this kind with an error.
        refuses: &'static str,
    }

    const FOLDER: &str = "/dav/my%20backups/";

    impl StandIn {
        fn new() -> Self {
            let files = BTreeMap::from([(FOLDER.to_owned(), Vec::new())]);
            Self { files: Arc::new(Mutex::new(files)), keeps: usize::MAX, refuses: "" }
        }

        async fn start(&self) -> MockServer {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(self.clone()).mount(&server).await;
            server
        }

        fn names(&self) -> Vec<String> {
            let files = self.files.lock().unwrap();
            files.keys().filter_map(|name| name.strip_prefix(FOLDER)).map(Into::into).collect()
        }
    }

    fn parent(path: &str) -> &str {
        let path = path.trim_end_matches('/');
        &path[..path.rfind('/').unwrap() + 1]
    }

    impl Respond for StandIn {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let header = |name| request.headers.get(name).map(|value| value.to_str().unwrap());
            // backup:hunter2
            if header("authorization") != Some("Basic YmFja3VwOmh1bnRlcjI=") {
                return ResponseTemplate::new(401);
            }
            let method = request.method.as_str();
            if method == self.refuses {
                return ResponseTemplate::new(507).set_body_string("<d:error>full</d:error>");
            }
            let path = request.url.path().to_owned();
            // As Nextcloud does it.
            if path.ends_with(".part") || path.ends_with(".filepart") {
                return ResponseTemplate::new(400);
            }
            let mut files = self.files.lock().unwrap();
            if matches!(method, "PUT" | "MKCOL") && !files.contains_key(parent(&path)) {
                return ResponseTemplate::new(409);
            }
            ResponseTemplate::new(match method {
                "PUT" => {
                    let kept = request.body.len().min(self.keeps);
                    files.insert(path, request.body[..kept].to_vec());
                    201
                }
                "MKCOL" if files.contains_key(&path) => 405,
                "MKCOL" => {
                    assert!(path.ends_with('/'));
                    files.insert(path, Vec::new());
                    201
                }
                "DELETE" if files.remove(&path).is_some() => 204,
                "MOVE" => {
                    assert_eq!(header("overwrite"), Some("T"));
                    let to = url::Url::parse(header("destination").unwrap()).unwrap();
                    let data = files.remove(&path).unwrap();
                    files.insert(to.path().to_owned(), data);
                    201
                }
                "GET" if files.contains_key(&path) => {
                    return ResponseTemplate::new(200).set_body_bytes(files[&path].clone());
                }
                "PROPFIND" if files.contains_key(&path) => {
                    let children = header("depth").unwrap() == "1";
                    let shown = files
                        .iter()
                        .filter(|(name, _)| **name == path || children && parent(name) == path);
                    return ResponseTemplate::new(207).set_body_string(describe(shown));
                }
                _ => 404,
            })
        }
    }

    fn describe<'a>(files: impl Iterator<Item = (&'a String, &'a Vec<u8>)>) -> String {
        let mut xml =
            r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#.to_owned();
        for (name, data) in files {
            let modified = httpdate::fmt_http_date(SystemTime::now());
            // As Apache does it: what a folder does not have comes in a second part.
            let (about, missing) = if name.ends_with('/') {
                ("<D:resourcetype><D:collection/></D:resourcetype>".into(), "<D:getcontentlength/>")
            } else {
                let size = data.len();
                (format!("<D:getcontentlength>{size}</D:getcontentlength><D:resourcetype/>"), "")
            };
            write!(
                xml,
                "<D:response><D:href>{name}</D:href>\
                 <D:propstat><D:prop><D:getlastmodified>{modified}</D:getlastmodified>{about}\
                 </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>\
                 <D:propstat><D:prop>{missing}</D:prop>\
                 <D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response>"
            )
            .unwrap();
        }
        xml + "</D:multistatus>"
    }

    fn settings(server: &str) -> Settings {
        [
            ("url", format!("{server}/dav/my backups")),
            ("username", "backup".into()),
            ("password", "hunter2".into()),
        ]
        .map(|(id, value)| (id.to_owned(), Secret::from(value)))
        .into()
    }

    fn webdav(server: &str) -> Box<dyn BackupStore> {
        open("webdav", settings(server)).unwrap()
    }

    fn data(bytes: impl Into<Vec<u8>>) -> BoxRead {
        Box::pin(io::Cursor::new(bytes.into()))
    }

    /// Gives a few bytes, and then what `rest` gives.
    fn half_then(
        rest: impl futures_util::Stream<Item = io::Result<&'static [u8]>> + Send + 'static,
    ) -> BoxRead {
        let start = futures_util::stream::iter([Ok(&b"half"[..])]);
        Box::pin(tokio_util::io::StreamReader::new(Box::pin(start.chain(rest))))
    }

    fn large() -> Vec<u8> {
        (0..3_000_000u32).map(|n| (n / 7) as u8).collect()
    }

    async fn read(store: &dyn BackupStore, name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    #[tokio::test]
    async fn webdav_works() {
        let stand_in = StandIn::new();
        let server = stand_in.start().await;
        let store = webdav(&server.uri());
        assert_eq!(store.put("shop/db/1.dump", data("old")).await.unwrap(), 3);
        assert_eq!(store.put("shop/db/1.dump", data(large())).await.unwrap(), 3_000_000);
        store.put("2.dump", data("")).await.unwrap();
        assert!(read(&*store, "shop/db/1.dump").await == large());
        assert_eq!(stand_in.names(), ["", "2.dump", "shop/", "shop/db/", "shop/db/1.dump"]);

        let mut files = store.list().await.unwrap();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.size)).collect();
        assert_eq!(found, [("2.dump", 0), ("shop/db/1.dump", 3_000_000)]);
        assert!(files[0].modified_ms > 1_767_225_600_000);

        store.remove("shop/db/1.dump").await.unwrap();
        store.remove("shop/db/1.dump").await.unwrap();
        assert_eq!(store.get("shop/db/1.dump").await.err().unwrap().code(), "not_found");
    }

    #[tokio::test]
    async fn webdav_explains_a_refusal() {
        let stand_in = StandIn::new();
        let server = stand_in.start().await;
        let mut wrong = settings(&server.uri());
        wrong.insert("password".into(), Secret::from("not-hunter2"));
        let store = open::<dyn BackupStore>("webdav", wrong).unwrap();
        let error = store.list().await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.public_message().contains("WebDAV"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));

        // A folder that is gone must not look like a store without backups.
        stand_in.files.lock().unwrap().clear();
        let store = webdav(&server.uri());
        for error in
            [store.put("1.dump", data("x")).await.unwrap_err(), store.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{error}");
        }
        assert!(stand_in.names().is_empty());
    }

    #[tokio::test]
    async fn a_password_in_the_address_is_refused() {
        // The address is shown in the dashboard, and is sent along when a file is renamed.
        let error = open::<dyn BackupStore>("webdav", settings("https://a:hunter2@dav.test"));
        let error = error.err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn an_answer_that_is_no_list_is_an_error() {
        // An empty list would mean that there are no backups.
        let file = |rest: &str| {
            format!(
                r#"<multistatus xmlns="DAV:"><response><href>/dav/my%20backups/</href><propstat>
                <prop><resourcetype><collection/></resourcetype></prop></propstat></response>
                <response>{rest}</response></multistatus>"#
            )
        };
        for (status, body) in [
            (200, "<html><body>Welcome</body></html>".to_owned()),
            (207, "<html><body>Welcome</body></html>".to_owned()),
            (207, r#"<multistatus xmlns="DAV:"></multistatus>"#.to_owned()),
            (207, file("<href>/dav/my%20backups/1.dump</href>")),
            (207, file("<href>/elsewhere/1.dump</href>")),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_string(&body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            assert!(webdav(&server.uri()).list().await.is_err(), "{body}");
        }
    }

    #[tokio::test]
    async fn folders_without_an_end_are_an_error() {
        let server = MockServer::start().await;
        // Whatever folder is asked about, one more is in it.
        let answer = |request: &Request| {
            let path = request.url.path();
            let folder = |path: &str| {
                format!(
                    "<response><href>{path}</href><propstat><prop><resourcetype><collection/>\
                     </resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response>"
                )
            };
            // A short address each time, or the test would send megabytes.
            let inside = folder(&format!("{path}a/")).repeat(if path.len() < 30 { 60 } else { 0 });
            ResponseTemplate::new(207).set_body_string(format!(
                "<multistatus xmlns=\"DAV:\">{}{inside}</multistatus>",
                folder(path)
            ))
        };
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = webdav(&server.uri()).list().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[tokio::test]
    async fn an_upload_that_fails_leaves_the_old_backup() {
        let good = StandIn::new();
        let server = good.start().await;
        let store = webdav(&server.uri());
        store.put("1.dump", data("old")).await.unwrap();

        let broken = half_then(futures_util::stream::iter([Err(io::Error::other("no database"))]));
        let error = store.put("1.dump", broken).await.unwrap_err();
        assert!(error.to_string().contains("no database"), "{error}");
        assert_eq!(good.names(), ["", "1.dump"]);

        for bad in [
            // Some servers save an empty file when they are not told the size.
            StandIn { keeps: 0, ..good.clone() },
            StandIn { refuses: "PUT", ..good.clone() },
            StandIn { refuses: "MOVE", ..good.clone() },
        ] {
            let server = bad.start().await;
            assert!(webdav(&server.uri()).put("1.dump", data(large())).await.is_err());
            assert_eq!(good.names(), ["", "1.dump"], "{} {}", bad.keeps, bad.refuses);
        }
        assert_eq!(read(&*store, "1.dump").await, b"old");
    }

    #[tokio::test]
    async fn an_unfinished_upload_is_not_listed() {
        let stand_in = StandIn::new();
        let part = format!("{FOLDER}1.dump.unfinished");
        stand_in.files.lock().unwrap().insert(part, b"half".to_vec());
        let server = stand_in.start().await;
        let store = webdav(&server.uri());
        assert!(store.list().await.unwrap().is_empty());
        store.remove("1.dump").await.unwrap();
        assert_eq!(stand_in.names(), [""]);
    }

    #[tokio::test]
    async fn an_upload_that_stands_still_ends() {
        let server = StandIn::new().start().await;
        let mut store = WebDav::new(settings(&server.uri())).unwrap();
        store.patience = Duration::from_millis(200);
        let stuck = half_then(futures_util::stream::pending());
        let error = store.put("1.dump", stuck).await.unwrap_err();
        assert!(error.public_message().contains("stood still"), "{error}");
    }

    /// Answers one request with half a file, then ends the connection or stays silent.
    async fn half_a_file(silent: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 8\r\n\r\nhalf").await.unwrap();
            if silent {
                std::future::pending::<()>().await;
            }
        });
        address
    }

    #[tokio::test]
    async fn a_download_that_is_cut_off_is_an_error() {
        for silent in [false, true] {
            let mut store = WebDav::new(settings(&half_a_file(silent).await)).unwrap();
            store.patience = Duration::from_millis(200);
            let mut file = store.get("1.dump").await.unwrap();
            assert!(file.read_to_end(&mut Vec::new()).await.is_err(), "silent: {silent}");
        }
    }

    #[tokio::test]
    async fn names_cannot_leave_the_folder() {
        // Refused before connecting, so no server is needed.
        let store = webdav("http://127.0.0.1:1");
        assert!(matches!(store.put("../x", data("x")).await, Err(Error::Invalid { .. })));
        assert!(matches!(store.get("../x").await, Err(Error::Invalid { .. })));
        assert!(matches!(store.remove("/etc/hostname").await, Err(Error::Invalid { .. })));
        assert!(matches!(store.put("x.unfinished", data("x")).await, Err(Error::Invalid { .. })));
    }
}
