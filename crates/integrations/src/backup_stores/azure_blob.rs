//! Azure Blob Storage: <https://learn.microsoft.com/en-us/rest/api/storageservices/>
//!
//! A large file is sent as blocks, which show up as a file only when their list is saved. Every
//! request is signed with the account's key ("Shared Key").

use std::{
    io,
    sync::Arc,
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use aws_lc_rs::{
    hmac,
    rand::{self, SecureRandom},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use bytes::{Bytes, BytesMut};
use chrono::DateTime;
use futures_util::stream;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, Request, Response, StatusCode, header};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::io::AsyncReadExt;
use tokio_util::io::StreamReader;
use url::Url;

use super::{BackupStore, BoxRead, StoredFile, check_name};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn BackupStore> {
        id: "azure_blob",
        name: "Azure Blob Storage",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "account",
                "Storage account",
                "The name of the storage account, as the Azure portal shows it.",
            ),
            Field::secret(
                "key",
                "Access key",
                "One of the two keys under \"Access keys\" of the storage account. It opens the \
                 whole account, so use an account that only holds backups.",
            ),
            Field::text("container", "Container", "The name of a container that is already there."),
            Field::text(
                "folder",
                "Folder",
                "Keeps the backups in this folder of the container, such as podnest/main.",
            )
            .optional(),
            Field::text(
                "url",
                "Address",
                "Leave it empty for https://ACCOUNT.blob.core.windows.net. Fill it in for another \
                 Azure cloud or a server that works like Azure.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Azure(Arc::new(Container::new(settings)?)))),
    }
}

/// The version of Azure's interface that this is written for.
const VERSION: &str = "2021-08-06";
/// One block is held in memory. Azure takes 50,000 of them, which is 1.5 TB.
const BLOCK_SIZE: usize = 32 * 1024 * 1024;
const MAX_BLOCKS: usize = 50_000;
/// How much is asked for at once when reading.
const PIECE_SIZE: u64 = 8 * 1024 * 1024;
/// How often a request is sent before giving up.
const TRIES: u32 = 5;
/// Marks the empty file that is made only to throw an unfinished upload away, so that no list
/// shows it.
const UNFINISHED: &str = "x-ms-meta-podnestunfinished";

struct Azure(Arc<Container>);

struct Container {
    http: Http,
    /// The container's own address.
    url: Url,
    account: String,
    key: hmac::Key,
    /// Empty, or ends with `/`.
    folder: String,
    block_size: usize,
    piece_size: u64,
    /// The wait before the second try. It doubles each time.
    pause: Duration,
}

/// What to ask for.
#[derive(Clone, Default)]
struct Ask<'a> {
    method: Method,
    /// The full name of a blob. Empty means the container itself.
    blob: &'a str,
    query: &'a [(&'a str, &'a str)],
    headers: &'a [(&'static str, &'a str)],
    body: Bytes,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    blobs: Blobs,
    #[serde(default)]
    next_marker: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Blobs {
    #[serde(default)]
    blob: Vec<Blob>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Blob {
    name: String,
    properties: Properties,
    metadata: Option<Metadata>,
}

#[derive(Deserialize)]
struct Properties {
    #[serde(rename = "Last-Modified")]
    modified: String,
    #[serde(rename = "Content-Length")]
    size: u64,
}

#[derive(Deserialize)]
struct Metadata {
    podnestunfinished: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BlockList {
    uncommitted_blocks: Option<Uncommitted>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Uncommitted {
    #[serde(default)]
    block: Vec<serde::de::IgnoredAny>,
}

impl Container {
    fn new(mut settings: Settings) -> Result<Self> {
        // As they are sent, so that `Http` finds them in errors.
        for value in settings.values_mut() {
            *value = value.expose().trim().into();
        }
        let text = |id| settings.need(id).map(|value: Secret| value.expose().to_owned());
        let account = text("account")?;
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        if !(3..=24).contains(&account.len()) || !account.bytes().all(allowed) {
            let message = "A storage account's name has 3 to 24 small letters and digits.";
            return Err(Error::invalid("account", message));
        }
        let name = text("container")?;
        if !(3..=63).contains(&name.len()) || !name.bytes().all(|b| allowed(b) || b == b'-') {
            let message = "A container's name has 3 to 63 small letters, digits and -.";
            return Err(Error::invalid("container", message));
        }
        let wrong_key = || Error::invalid("key", "This is not an access key of a storage account.");
        let key = BASE64_STANDARD.decode(text("key")?).map_err(|_| wrong_key())?;
        if key.is_empty() {
            return Err(wrong_key());
        }
        let mut url = if settings.contains_key("url") {
            settings.url("url")?
        } else {
            Url::parse(&format!("https://{account}.blob.core.windows.net"))
                .map_err(|_| Error::invalid("account", "This name is not allowed."))?
        };
        url.set_query(None);
        url.set_fragment(None);
        let url = join(&url, [name.as_str()])?;

        let folder = settings.optional("folder");
        let mut folder =
            folder.map_or_else(String::new, |f| f.expose().trim_matches('/').to_owned());
        if !folder.is_empty() {
            check_name(&folder)
                .map_err(|_| Error::invalid("folder", "This folder name is not allowed."))?;
            folder.push('/');
        }
        Ok(Self {
            http: Http::new("Azure", &settings)?,
            url,
            account,
            key: hmac::Key::new(hmac::HMAC_SHA256, &key),
            folder,
            block_size: BLOCK_SIZE,
            piece_size: PIECE_SIZE,
            pause: Duration::from_secs(1),
        })
    }

    /// The full name of a file in the container.
    fn blob(&self, name: &str) -> Result<String> {
        check_name(name)?;
        Ok(format!("{}{name}", self.folder))
    }

    /// The signed request.
    fn request(&self, ask: &Ask<'_>, now: SystemTime) -> Result<Request> {
        let parts = ask.blob.split('/').filter(|part| !part.is_empty());
        let mut url = join(&self.url, parts)?;
        if !ask.query.is_empty() {
            url.query_pairs_mut().extend_pairs(ask.query);
        }
        let date = httpdate::fmt_http_date(now);
        let mut ours = vec![("x-ms-date", date.as_str()), ("x-ms-version", VERSION)];
        ours.extend(ask.headers.iter().filter(|(name, _)| name.starts_with("x-ms-")));
        ours.sort_unstable();
        let other = |wanted| {
            ask.headers.iter().find(|(name, _)| *name == wanted).map_or("", |(_, value)| *value)
        };
        let length = match ask.body.len() {
            0 => String::new(),
            length => length.to_string(),
        };

        let mut signed = format!(
            "{}\n\n\n{length}\n\n\n\n\n{}\n{}\n\n\n",
            ask.method,
            other("if-match"),
            other("if-none-match"),
        );
        for (name, value) in &ours {
            signed += &format!("{name}:{value}\n");
        }
        signed += &format!("/{}{}", self.account, url.path());
        let mut query: Vec<_> = ask.query.to_vec();
        query.sort_unstable();
        for (name, value) in query {
            signed += &format!("\n{name}:{value}");
        }
        let signature = BASE64_STANDARD.encode(hmac::sign(&self.key, signed.as_bytes()));

        // A slow line still gets 50 KB a second through. Azure may also take a while to put a
        // very large file together.
        let patience = Duration::from_secs(600 + ask.body.len() as u64 / 50_000);
        let mut request = self.http.request(ask.method.clone(), url).timeout(patience);
        let plain = ask.headers.iter().filter(|(name, _)| !name.starts_with("x-ms-"));
        for (name, value) in ours.iter().chain(plain) {
            request = request.header(*name, *value);
        }
        request =
            request.header("authorization", format!("SharedKey {}:{signature}", self.account));
        // Azure wants to be told also when there is nothing.
        if ask.method == Method::PUT {
            request = request.header(header::CONTENT_LENGTH, ask.body.len());
        }
        request.body(ask.body.clone()).build().map_err(|error| self.http.failed(error))
    }

    async fn send(&self, ask: Ask<'_>) -> Result<Response> {
        self.retry(|| async { self.http.execute(self.request(&ask, SystemTime::now())?).await })
            .await
    }

    async fn ask_xml<T: DeserializeOwned>(&self, ask: Ask<'_>) -> Result<T> {
        let answer = self
            .retry(|| async {
                let answer = self.http.execute(self.request(&ask, SystemTime::now())?).await?;
                self.http.text(answer).await
            })
            .await?;
        quick_xml::de::from_str(&answer).map_err(|_| self.strange())
    }

    /// Tries again after a problem that can pass. Every request here can be sent twice.
    async fn retry<T, F>(&self, action: impl Fn() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let mut pause = self.pause;
        for _ in 1..TRIES {
            match action().await {
                // `Http` gives this for a lost connection and an overloaded server.
                Err(Error::Conflict { .. }) => tokio::time::sleep(pause).await,
                result => return result,
            }
            pause *= 2;
        }
        action().await
    }

    fn strange(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand.")
    }

    /// Sends a whole file in one request.
    async fn put_whole(&self, blob: &str, data: Bytes) -> Result<()> {
        let headers = [("x-ms-blob-type", "BlockBlob")];
        let ask = Ask { method: Method::PUT, blob, headers: &headers, body: data, query: &[] };
        self.send(ask).await.map_err(no_container)?;
        Ok(())
    }

    /// Sends `block` and everything after it, saves their list, and returns the size of it all.
    async fn put_blocks(&self, blob: &str, mut block: Bytes, data: &mut BoxRead) -> Result<u64> {
        // Two uploads of the same name never mix their blocks. All ids must be equally long.
        let mut upload = [0; 8];
        rand::SystemRandom::new()
            .fill(&mut upload)
            .map_err(|_| Error::Internal(anyhow::anyhow!("no random numbers")))?;
        let upload = hex::encode(upload);
        let mut size = 0;
        let mut list = String::new();
        for number in 1.. {
            if number > MAX_BLOCKS {
                return Err(self.http.error("cannot keep a backup this large."));
            }
            size += block.len() as u64;
            let last = block.len() < self.block_size;
            let id = BASE64_STANDARD.encode(format!("{upload}-{number:05}"));
            let query = [("comp", "block"), ("blockid", &*id)];
            let ask = Ask { method: Method::PUT, blob, query: &query, body: block, headers: &[] };
            self.send(ask).await.map_err(no_container)?;
            list += &format!("<Latest>{id}</Latest>");
            if last {
                break;
            }
            block = read_block(data, self.block_size).await?;
            if block.is_empty() {
                break;
            }
        }
        let body = format!("<BlockList>{list}</BlockList>").into();
        let query = [("comp", "blocklist")];
        self.send(Ask { method: Method::PUT, blob, query: &query, body, headers: &[] }).await?;
        Ok(size)
    }

    /// Whether there was such a file.
    async fn delete(&self, blob: &str) -> Result<bool> {
        let headers = [("x-ms-delete-snapshots", "include")];
        let ask = Ask { method: Method::DELETE, blob, headers: &headers, ..Ask::default() };
        match self.send(ask).await {
            Ok(_) => Ok(true),
            Err(Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Frees the blocks of an upload that was never finished, if there is no file of this name.
    ///
    /// Azure has no request for that. Saving an empty list of blocks throws them away and makes an
    /// empty file, which is then deleted. Azure would also throw them away after a week.
    async fn discard(&self, blob: &str) -> Result<()> {
        let query = [("blocklisttype", "uncommitted"), ("comp", "blocklist")];
        let ask = Ask { method: Method::GET, blob, query: &query, ..Ask::default() };
        let blocks: BlockList = match self.ask_xml(ask).await {
            Ok(blocks) => blocks,
            Err(Error::NotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        if blocks.uncommitted_blocks.is_none_or(|blocks| blocks.block.is_empty()) {
            return Ok(());
        }
        // Never over a finished file.
        let headers = [("if-none-match", "*"), (UNFINISHED, "1")];
        let query = [("comp", "blocklist")];
        let body = Bytes::from_static(b"<BlockList></BlockList>");
        let ask = Ask { method: Method::PUT, blob, query: &query, headers: &headers, body };
        let answer = self.http.ask(self.request(&ask, SystemTime::now())?).await?;
        match answer.status() {
            // Another upload of this name was finished just now, and that dropped the blocks.
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => Ok(()),
            status if status.is_success() => self.delete(blob).await.map(drop),
            status => Err(self.http.answered(status, "")),
        }
    }

    /// The bytes from `from` up to, but not including, `to`.
    async fn piece(&self, blob: &str, tag: Option<&str>, from: u64, to: u64) -> Result<Bytes> {
        let range = format!("bytes={from}-{}", to - 1);
        let mut headers = vec![("x-ms-range", range.as_str())];
        // Two versions of a file are never mixed.
        headers.extend(tag.map(|tag| ("if-match", tag)));
        let ask = Ask { method: Method::GET, blob, headers: &headers, ..Ask::default() };
        self.retry(|| async {
            let answer = self.http.execute(self.request(&ask, SystemTime::now())?).await?;
            // A server that does not know ranges would send the whole file.
            if answer.content_length().is_some_and(|size| size != to - from) {
                return Err(self.http.error("sent another part of the backup than asked for."));
            }
            let bytes = self.http.up_to(answer, (to - from) as usize).await?;
            if bytes.len() as u64 != to - from {
                return Err(self.http.error("sent only a part of the backup."));
            }
            Ok(bytes)
        })
        .await
    }
}

/// Reads until the block is full. It is only shorter, or empty, at the end of the data.
async fn read_block(data: &mut BoxRead, size: usize) -> io::Result<Bytes> {
    let mut block = BytesMut::with_capacity(size);
    while block.len() < size {
        let missing = (size - block.len()) as u64;
        if data.take(missing).read_buf(&mut block).await? == 0 {
            break;
        }
    }
    Ok(block.freeze())
}

/// For requests where only the container can be missing.
fn no_container(error: Error) -> Error {
    match error {
        Error::NotFound { .. } => {
            Error::invalid("container", "The storage account has no container with this name.")
        }
        error => error,
    }
}

#[async_trait]
impl BackupStore for Azure {
    async fn put(&self, name: &str, mut data: BoxRead) -> Result<u64> {
        let container = &self.0;
        let blob = container.blob(name)?;
        let first = read_block(&mut data, container.block_size).await?;
        if first.len() < container.block_size {
            let size = first.len() as u64;
            container.put_whole(&blob, first).await?;
            return Ok(size);
        }
        let result = container.put_blocks(&blob, first, &mut data).await;
        if result.is_err() {
            // They only take up space. If this fails too, `remove` tries again.
            container.discard(&blob).await.ok();
        }
        result
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        let blob = self.0.blob(name)?;
        let ask = Ask { method: Method::HEAD, blob: &blob, ..Ask::default() };
        let about = self.0.send(ask).await.map_err(|error| match error {
            Error::NotFound { .. } => Error::not_found("backup"),
            error => error,
        })?;
        let header = |name| Some(about.headers().get(name)?.to_str().ok()?.to_owned());
        let size = header("content-length").and_then(|size| size.parse::<u64>().ok());
        let size = size.ok_or_else(|| self.0.strange())?;
        let tag = header("etag");

        // In pieces, so that a short problem does not end the restore of a large backup.
        let container = self.0.clone();
        let pieces = stream::try_unfold(0, move |from| {
            let (container, blob, tag) = (container.clone(), blob.clone(), tag.clone());
            async move {
                if from == size {
                    return Ok(None);
                }
                let to = size.min(from + container.piece_size);
                let bytes = container.piece(&blob, tag.as_deref(), from, to).await;
                Ok::<_, io::Error>(Some((bytes.map_err(io::Error::other)?, to)))
            }
        });
        Ok(Box::pin(StreamReader::new(Box::pin(pieces))))
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let blob = self.0.blob(name)?;
        if self.0.delete(&blob).await? {
            return Ok(());
        }
        self.0.discard(&blob).await
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        let container = &self.0;
        let mut files = Vec::new();
        let mut marker = String::new();
        let (mut pages, mut seen) = (0, 0);
        loop {
            let mut query = vec![
                ("comp", "list"),
                ("include", "metadata"),
                ("prefix", container.folder.as_str()),
                ("restype", "container"),
            ];
            if !marker.is_empty() {
                query.push(("marker", &marker));
            }
            let ask = Ask { method: Method::GET, query: &query, ..Ask::default() };
            let page: Page = container.ask_xml(ask).await.map_err(no_container)?;
            pages += 1;
            seen += page.blobs.blob.len();
            container.http.check_length(pages, seen)?;
            for blob in page.blobs.blob {
                if blob.metadata.is_some_and(|data| data.podnestunfinished.is_some()) {
                    continue;
                }
                // Files that Podnest did not put there can have any name, and are left out.
                let Some(name) = blob.name.strip_prefix(&container.folder) else { continue };
                if check_name(name).is_err() {
                    continue;
                }
                let modified = DateTime::parse_from_rfc2822(&blob.properties.modified)
                    .map_err(|_| container.strange())?;
                files.push(StoredFile {
                    name: name.to_owned(),
                    size: blob.properties.size,
                    modified_ms: modified.timestamp_millis(),
                });
            }
            if page.next_marker.is_empty() {
                return Ok(files);
            }
            marker = page.next_marker;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use tokio::io::AsyncReadExt;
    use wiremock::{Mock, MockServer, Request as Asked, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    // The account and key that Microsoft publishes for Azurite.
    const ACCOUNT: &str = "devstoreaccount1";
    const KEY: &str =
        "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

    fn settings(url: &str) -> Settings {
        Settings::from([
            ("url".into(), Secret::from(url)),
            ("account".into(), Secret::from(ACCOUNT)),
            ("key".into(), Secret::from(KEY)),
            ("container".into(), Secret::from("backups")),
            ("folder".into(), Secret::from("podnest/main")),
        ])
    }

    /// Sends and reads in small parts, and does not wait before it tries again.
    fn store(url: &str, block_size: usize) -> Azure {
        let mut container = Container::new(settings(url)).unwrap();
        container.block_size = block_size;
        container.piece_size = block_size as u64;
        container.pause = Duration::ZERO;
        Azure(Arc::new(container))
    }

    fn data(bytes: impl Into<Vec<u8>>) -> BoxRead {
        Box::pin(io::Cursor::new(bytes.into()))
    }

    /// Gives some bytes and then fails.
    fn cut_off(size: usize) -> BoxRead {
        let broken = stream::iter([Err::<Bytes, _>(io::Error::other("cut off"))]);
        Box::pin(data(vec![7; size]).chain(StreamReader::new(broken)))
    }

    async fn read(store: &Azure, name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    async fn names(store: &Azure) -> Vec<(String, u64)> {
        let mut files: Vec<_> =
            store.list().await.unwrap().into_iter().map(|file| (file.name, file.size)).collect();
        files.sort();
        files
    }

    /// Azurite, Microsoft's own stand-in for Azure.
    struct Server {
        container: String,
        url: String,
    }

    impl Server {
        async fn start() -> Self {
            let container = docker(&[
                "run",
                "-d",
                "--rm",
                "-p",
                "127.0.0.1::10000",
                "mcr.microsoft.com/azure-storage/azurite:3.35.0",
                "azurite-blob",
                "--blobHost",
                "0.0.0.0",
                "--skipApiVersionCheck",
            ]);
            let mut server = Self { container, url: String::new() };
            let port = docker(&["port", &server.container, "10000/tcp"]);
            server.url = format!("http://{port}/{ACCOUNT}");
            let store = store(&server.url, BLOCK_SIZE).0;
            for _ in 0..100 {
                let query = [("restype", "container")];
                let ask = Ask { method: Method::PUT, query: &query, ..Ask::default() };
                if store.send(ask).await.is_ok() {
                    return server;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("Azurite did not start");
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.container]).output().ok();
        }
    }

    fn docker(args: &[&str]) -> String {
        let output = Command::new("docker").args(args).output().expect("tests need Docker");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// How many blocks of a file are waiting to be finished.
    async fn waiting(store: &Azure, name: &str) -> usize {
        let blob = store.0.blob(name).unwrap();
        let query = [("blocklisttype", "uncommitted"), ("comp", "blocklist")];
        let ask = Ask { method: Method::GET, blob: &blob, query: &query, ..Ask::default() };
        match store.0.ask_xml::<BlockList>(ask).await {
            Ok(list) => list.uncommitted_blocks.map_or(0, |blocks| blocks.block.len()),
            Err(Error::NotFound { .. }) => 0,
            Err(error) => panic!("{error}"),
        }
    }

    /// Sends one block and never finishes, as when Podnest loses its power.
    async fn leave_a_block(store: &Azure, name: &str) {
        let blob = store.0.blob(name).unwrap();
        let id = BASE64_STANDARD.encode("half");
        let query = [("comp", "block"), ("blockid", &*id)];
        let body = Bytes::from_static(b"half");
        let ask = Ask { method: Method::PUT, blob: &blob, query: &query, body, headers: &[] };
        store.0.send(ask).await.unwrap();
    }

    #[tokio::test]
    async fn azure_works_against_azurite() {
        let server = Server::start().await;
        let store = store(&server.url, 1024 * 1024);

        // Small files, and one with the same name.
        assert_eq!(store.put("shop-db/1.dump", data("old")).await.unwrap(), 3);
        assert_eq!(store.put("shop-db/1.dump", data("newer")).await.unwrap(), 5);
        assert_eq!(store.put("empty", data("")).await.unwrap(), 0);
        assert_eq!(read(&store, "shop-db/1.dump").await, b"newer");
        assert_eq!(read(&store, "empty").await, b"");

        // Large files: one that ends inside a block, and one that ends with a block.
        for size in [3 * 1024 * 1024 + 3, 2 * 1024 * 1024] {
            let large: Vec<u8> = (0..size).map(|i| (i / 7) as u8).collect();
            assert_eq!(store.put("large", data(large.clone())).await.unwrap(), size as u64);
            assert!(read(&store, "large").await == large, "{size}");
        }

        // An upload that is cut off leaves the older file alone, and no file of its own.
        for size in [100, 2 * 1024 * 1024] {
            assert!(store.put("shop-db/1.dump", cut_off(size)).await.is_err());
            assert!(store.put("broken", cut_off(size)).await.is_err());
        }
        assert_eq!(read(&store, "shop-db/1.dump").await, b"newer");
        assert_eq!(waiting(&store, "broken").await, 0);
        let expected = [("empty", 0), ("large", 2 * 1024 * 1024), ("shop-db/1.dump", 5)];
        assert_eq!(names(&store).await, expected.map(|(name, size)| (name.to_owned(), size)));
        assert!(store.list().await.unwrap()[0].modified_ms > 1_767_225_600_000);

        // What a power cut leaves behind is not offered, and `remove` frees it.
        leave_a_block(&store, "2.dump").await;
        assert_eq!(waiting(&store, "2.dump").await, 1);
        assert_eq!(names(&store).await.len(), 3);
        store.remove("2.dump").await.unwrap();
        assert_eq!(waiting(&store, "2.dump").await, 0);
        assert_eq!(names(&store).await.len(), 3);

        store.remove("large").await.unwrap();
        store.remove("large").await.unwrap();
        assert_eq!(store.get("large").await.err().unwrap().code(), "not_found");

        // Mistakes in the settings.
        let mut wrong = settings(&server.url);
        wrong.insert("key".into(), Secret::from("aHVudGVyMg=="));
        let refused = open::<dyn BackupStore>("azure_blob", wrong).unwrap();
        for error in [
            refused.put("1", data("x")).await.unwrap_err(),
            refused.list().await.unwrap_err(),
            refused.get("empty").await.err().unwrap(),
            refused.remove("empty").await.unwrap_err(),
        ] {
            assert!(error.public_message().contains("Azure refused"), "{error}");
            assert!(!format!("{error:?}").contains("aHVudGVyMg"));
        }
        let mut wrong = settings(&server.url);
        wrong.insert("container".into(), Secret::from("nowhere"));
        let nowhere = open::<dyn BackupStore>("azure_blob", wrong).unwrap();
        for error in
            [nowhere.put("1", data("x")).await.unwrap_err(), nowhere.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "container"));
        }
    }

    #[tokio::test]
    async fn a_short_problem_does_not_end_an_upload() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("PUT")).respond_with(ResponseTemplate::new(201)).mount(&server).await;
        assert_eq!(store(&server.uri(), 4).put("1.dump", data("abcdef")).await.unwrap(), 6);
        let asked: Vec<Asked> = server.received_requests().await.unwrap();
        // The first block three times, the second, and the list.
        assert_eq!(asked.len(), 5);
        assert!(asked[4].url.query() == Some("comp=blocklist"));
    }

    #[tokio::test]
    async fn a_list_without_an_end_is_an_error() {
        let server = MockServer::start().await;
        let page = "<EnumerationResults><Blobs></Blobs><NextMarker>more</NextMarker>\
                    </EnumerationResults>";
        let answer = ResponseTemplate::new(200).set_body_string(page);
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = store(&server.uri(), 4).list().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[test]
    fn what_is_filled_in_is_checked() {
        for (field, value) in [
            ("account", "Has Capitals"),
            ("account", "evil.test/x"),
            ("container", "../other"),
            ("key", "not base64!"),
            ("folder", "../up"),
            ("url", "ftp://azure.test"),
        ] {
            let mut wrong = settings("https://azure.test");
            wrong.insert(field.into(), Secret::from(value));
            let error = open::<dyn BackupStore>("azure_blob", wrong).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error}");
            assert!(!format!("{error:?}").contains("not base64"));
        }
    }
}
