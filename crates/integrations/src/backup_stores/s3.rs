//! S3 and storage that works like it: <https://docs.aws.amazon.com/AmazonS3/latest/API/>
//!
//! The bucket is always part of the path, which every known server but Alibaba's and Tencent's
//! takes. Each piece of a file is signed together with its checksum, so the server refuses one that
//! was damaged on the way.

use std::{io, sync::Arc, time::Duration};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use futures_util::stream;
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder, Response};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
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
        id: "s3",
        name: "S3 or compatible storage",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "The S3 address (endpoint) your provider shows, without the bucket. Leave it empty \
                 for Amazon S3.",
            )
            .optional(),
            Field::text(
                "region",
                "Region",
                "The bucket's region, such as eu-central-1. Amazon needs it. For Cloudflare R2 \
                 enter auto. If empty, it is us-east-1, which most other servers accept.",
            )
            .optional(),
            Field::text("bucket", "Bucket", "The name of a bucket that is already there."),
            Field::text(
                "folder",
                "Folder",
                "Keeps the backups in this folder of the bucket, such as podnest/main.",
            )
            .optional(),
            Field::secret(
                "access_key",
                "Access key ID",
                "It must be allowed to list, read, write and delete files in the bucket.",
            ),
            Field::secret("secret_key", "Secret access key", "Shown together with the access key."),
            Field::text(
                "part_size_mb",
                "Part size in MB",
                "Large files are sent in parts of this size, and one part is held in memory. A \
                 file can have 10,000 parts. If empty, it is 32, enough for files up to 312 GB.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(S3(Arc::new(Bucket::new(settings)?)))),
    }
}

const MIB: usize = 1024 * 1024;
const PART_SIZE: usize = 32 * MIB;
/// S3 allows no more parts in one file.
const MAX_PARTS: usize = 10_000;
/// How much is asked for at once when reading.
const PIECE_SIZE: u64 = 8 * MIB as u64;
/// How often a request is sent before giving up.
const TRIES: u32 = 5;

/// All but the characters that a signed address leaves as they are.
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

struct S3(Arc<Bucket>);

struct Bucket {
    http: Http,
    /// Where the bucket's server is.
    url: Url,
    region: String,
    name: String,
    /// Empty, or ends with `/`.
    folder: String,
    access_key: Secret,
    secret_key: Secret,
    part_size: usize,
    piece_size: u64,
    /// The wait before the second try. It doubles each time.
    pause: Duration,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    #[serde(default)]
    contents: Vec<Item>,
    is_truncated: bool,
    next_continuation_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    key: String,
    size: u64,
    last_modified: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Started {
    upload_id: String,
}

#[derive(Deserialize)]
struct Unfinished {
    #[serde(default, rename = "Upload")]
    uploads: Vec<Upload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Upload {
    key: String,
    upload_id: String,
}

impl Bucket {
    fn new(settings: Settings) -> Result<Self> {
        let text = |id| settings.optional(id).map(|value| value.expose().trim().to_owned());
        let one_name = |id: &str, value: &str| {
            if check_name(value).is_err() || value.contains('/') {
                let message = "Only letters, digits, dots, - and _ are allowed here.";
                return Err(Error::invalid(id, message));
            }
            Ok(())
        };

        let region = text("region");
        if let Some(region) = &region {
            one_name("region", region)?;
        }
        let url = match (settings.contains_key("url"), &region) {
            (true, _) => settings.url("url")?,
            (false, Some(region)) => Url::parse(&format!("https://s3.{region}.amazonaws.com"))
                .map_err(|_| Error::invalid("region", "This region is not allowed."))?,
            (false, None) => {
                return Err(Error::invalid("region", "Amazon S3 needs the bucket's region."));
            }
        };
        let name = settings.need("bucket")?.expose().trim().to_owned();
        one_name("bucket", &name)?;

        let mut folder = text("folder").unwrap_or_default().trim_matches('/').to_owned();
        if !folder.is_empty() {
            check_name(&folder)
                .map_err(|_| Error::invalid("folder", "This folder name is not allowed."))?;
            folder.push('/');
        }
        let part_size = match text("part_size_mb") {
            Some(size) => match size.parse::<usize>() {
                // S3 refuses smaller parts.
                Ok(size) if (5..=1024).contains(&size) => size * MIB,
                _ => {
                    let message = "The part size must be a number from 5 to 1024.";
                    return Err(Error::invalid("part_size_mb", message));
                }
            },
            None => PART_SIZE,
        };
        Ok(Self {
            http: Http::new("S3 storage", &settings)?,
            url,
            region: region.unwrap_or_else(|| "us-east-1".into()),
            name,
            folder,
            access_key: settings.need("access_key")?.expose().trim().into(),
            secret_key: settings.need("secret_key")?.expose().trim().into(),
            part_size,
            piece_size: PIECE_SIZE,
            pause: Duration::from_secs(1),
        })
    }

    /// The full name of a file in the bucket.
    fn key(&self, name: &str) -> Result<String> {
        check_name(name)?;
        Ok(format!("{}{name}", self.folder))
    }

    /// The value of the header `Authorization`, version 4 of Amazon's signature.
    fn sign(&self, method: &Method, url: &Url, time: &str, checksum: &str) -> String {
        const SIGNED: &str = "host;x-amz-content-sha256;x-amz-date";
        let path = url.path();
        let query = url.query().unwrap_or_default();
        let host = host(url);
        let request = format!(
            "{method}\n{path}\n{query}\nhost:{host}\nx-amz-content-sha256:{checksum}\n\
             x-amz-date:{time}\n\n{SIGNED}\n{checksum}"
        );
        let date = &time[..8];
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", sha256(request.as_bytes()));
        let first = format!("AWS4{}", self.secret_key.expose()).into_bytes();
        let key = [date, &self.region, "s3", "aws4_request"]
            .iter()
            .fold(first, |key, part| hmac(&key, part.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={SIGNED}, Signature={}",
            self.access_key.expose(),
            hex::encode(hmac(&key, text.as_bytes()))
        )
    }

    /// An empty `key` means the bucket itself. The query must be sorted by name.
    fn request(
        &self,
        method: Method,
        key: &str,
        query: &[(&str, &str)],
        body: Bytes,
    ) -> Result<RequestBuilder> {
        let parts = key.split('/').filter(|part| !part.is_empty());
        let mut url = join(&self.url, [self.name.as_str()].into_iter().chain(parts))?;
        let encode = |text| utf8_percent_encode(text, ENCODE);
        let query: Vec<_> =
            query.iter().map(|(name, value)| format!("{name}={}", encode(value))).collect();
        url.set_query((!query.is_empty()).then(|| query.join("&")).as_deref());

        let time = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let checksum = sha256(&body);
        let signature = self.sign(&method, &url, &time, &checksum);
        // A slow line still gets 50 KB a second through.
        let patience = Duration::from_secs(60 + body.len() as u64 / 50_000);
        Ok(self
            .http
            .request(method, url)
            .header("authorization", signature)
            .header("x-amz-content-sha256", checksum)
            .header("x-amz-date", time)
            .timeout(patience)
            .body(body))
    }

    async fn ask(
        &self,
        method: Method,
        key: &str,
        query: &[(&str, &str)],
        body: Bytes,
    ) -> Result<Response> {
        let request = || self.request(method.clone(), key, query, body.clone());
        self.retry(|| async { self.http.send(request()?).await }).await
    }

    /// Like `ask`, for an answer in XML.
    async fn ask_xml(
        &self,
        method: Method,
        key: &str,
        query: &[(&str, &str)],
        body: Bytes,
    ) -> Result<String> {
        self.retry(|| async {
            // The server may put a very large file together before it answers.
            let request = self.request(method.clone(), key, query, body.clone())?;
            let answer = self.http.send(request.timeout(Duration::from_secs(600))).await?;
            answer.text().await.map_err(|error| self.http.failed(error))
        })
        .await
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

    fn parse<T: DeserializeOwned>(&self, xml: &str) -> Result<T> {
        quick_xml::de::from_str(xml).map_err(|_| self.strange())
    }

    fn strange(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand.")
    }

    /// Begins a large file and returns the id of the upload. Until `finish`, no list shows it.
    async fn start(&self, key: &str) -> Result<String> {
        let answer = self.ask_xml(Method::POST, key, &[("uploads", "")], Bytes::new()).await?;
        Ok(self.parse::<Started>(&answer)?.upload_id)
    }

    /// Returns the tag that `finish` needs.
    async fn send_part(&self, key: &str, id: &str, number: usize, part: Bytes) -> Result<String> {
        if number > MAX_PARTS {
            let message = "This backup is too large for the part size. Enter a larger one.";
            return Err(Error::invalid("part_size_mb", message));
        }
        let query = [("partNumber", &*number.to_string()), ("uploadId", id)];
        let answer = self.ask(Method::PUT, key, &query, part).await?;
        let tag = answer.headers().get("etag").and_then(|tag| tag.to_str().ok());
        tag.map(str::to_owned).ok_or_else(|| self.strange())
    }

    /// Sends `part` and everything after it, and returns the size of it all.
    async fn send_parts(
        &self,
        key: &str,
        id: &str,
        mut part: Bytes,
        data: &mut BoxRead,
    ) -> Result<u64> {
        let mut size = 0;
        let mut parts = String::new();
        for number in 1.. {
            size += part.len() as u64;
            let last = part.len() < self.part_size;
            let tag = self.send_part(key, id, number, part).await?;
            parts += &format!("<Part><PartNumber>{number}</PartNumber><ETag>{tag}</ETag></Part>");
            if last {
                break;
            }
            part = read_part(data, self.part_size).await?;
            if part.is_empty() {
                break;
            }
        }
        let body = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
        let answer = self.ask_xml(Method::POST, key, &[("uploadId", id)], body.into()).await?;
        // S3 can fail here after it has already sent the status 200.
        if !answer.contains("<CompleteMultipartUploadResult") {
            return Err(self.http.error("could not put the parts of the backup together."));
        }
        Ok(size)
    }

    async fn abort(&self, key: &str, id: &str) -> Result<()> {
        self.ask(Method::DELETE, key, &[("uploadId", id)], Bytes::new()).await?;
        Ok(())
    }

    /// Uploads that were begun and not finished, of files whose names start with `prefix`.
    async fn unfinished(&self, prefix: &str) -> Result<Vec<Upload>> {
        let query = [("prefix", prefix), ("uploads", "")];
        let answer = self.ask_xml(Method::GET, "", &query, Bytes::new()).await?;
        Ok(self.parse::<Unfinished>(&answer)?.uploads)
    }

    /// The bytes from `from` up to, but not including, `to`.
    async fn piece(&self, key: &str, tag: Option<&str>, from: u64, to: u64) -> Result<Bytes> {
        self.retry(|| async {
            let mut request = self
                .request(Method::GET, key, &[], Bytes::new())?
                .header("range", format!("bytes={from}-{}", to - 1))
                .timeout(Duration::from_secs(60 + (to - from) / 50_000));
            if let Some(tag) = tag {
                // Two versions of a file are never mixed.
                request = request.header("if-match", tag);
            }
            let answer = self.http.send(request).await?;
            // A server that does not know ranges would send the whole file.
            if answer.content_length().is_some_and(|size| size != to - from) {
                return Err(self.http.error("sent another part of the backup than asked for."));
            }
            let bytes = answer.bytes().await.map_err(|error| self.http.failed(error))?;
            if bytes.len() as u64 != to - from {
                return Err(self.http.error("sent only a part of the backup."));
            }
            Ok(bytes)
        })
        .await
    }
}

fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hmac(key: &[u8], text: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text);
    mac.finalize().into_bytes().to_vec()
}

/// Reads until the part is full. It is only shorter, or empty, at the end of the data.
async fn read_part(data: &mut BoxRead, size: usize) -> io::Result<Bytes> {
    let mut part = BytesMut::with_capacity(size);
    while part.len() < size {
        let missing = (size - part.len()) as u64;
        if data.take(missing).read_buf(&mut part).await? == 0 {
            break;
        }
    }
    Ok(part.freeze())
}

/// For requests where only the bucket can be missing.
fn no_bucket(error: Error) -> Error {
    match error {
        Error::NotFound { .. } => {
            Error::invalid("bucket", "The S3 storage has no bucket with this name.")
        }
        error => error,
    }
}

#[async_trait]
impl BackupStore for S3 {
    async fn put(&self, name: &str, mut data: BoxRead) -> Result<u64> {
        let bucket = &self.0;
        let key = bucket.key(name)?;
        let first = read_part(&mut data, bucket.part_size).await?;
        if first.len() < bucket.part_size {
            let size = first.len() as u64;
            bucket.ask(Method::PUT, &key, &[], first).await.map_err(no_bucket)?;
            return Ok(size);
        }
        let id = bucket.start(&key).await.map_err(no_bucket)?;
        let result = bucket.send_parts(&key, &id, first, &mut data).await;
        if result.is_err() {
            // It only takes up space. If this fails too, `remove` tries again.
            bucket.abort(&key, &id).await.ok();
        }
        result
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        let key = self.0.key(name)?;
        let about = self.0.ask(Method::HEAD, &key, &[], Bytes::new()).await;
        let about = about.map_err(|error| match error {
            Error::NotFound { .. } => Error::not_found("backup"),
            error => error,
        })?;
        let header = |name| Some(about.headers().get(name)?.to_str().ok()?.to_owned());
        let size = header("content-length").and_then(|size| size.parse::<u64>().ok());
        let size = size.ok_or_else(|| self.0.strange())?;
        let tag = header("etag");

        // In pieces, so that a short problem does not end the restore of a large backup.
        let bucket = self.0.clone();
        let pieces = stream::try_unfold(0, move |from| {
            let (bucket, key, tag) = (bucket.clone(), key.clone(), tag.clone());
            async move {
                if from == size {
                    return Ok(None);
                }
                let to = size.min(from + bucket.piece_size);
                let bytes = bucket.piece(&key, tag.as_deref(), from, to).await;
                Ok::<_, io::Error>(Some((bytes.map_err(io::Error::other)?, to)))
            }
        });
        Ok(Box::pin(StreamReader::new(Box::pin(pieces))))
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let bucket = &self.0;
        let key = bucket.key(name)?;
        match bucket.ask(Method::DELETE, &key, &[], Bytes::new()).await {
            Ok(_) | Err(Error::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
        // Uploads that a power cut ended only take up space. Some keys may not list them, and some
        // servers cannot, so a problem here is no reason to say that the file is still there.
        for upload in bucket.unfinished(&key).await.unwrap_or_default() {
            if upload.key == key {
                bucket.abort(&key, &upload.upload_id).await.ok();
            }
        }
        Ok(())
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        let bucket = &self.0;
        let mut files = Vec::new();
        let mut next: Option<String> = None;
        loop {
            let mut query = vec![("list-type", "2"), ("prefix", bucket.folder.as_str())];
            if let Some(token) = &next {
                query.insert(0, ("continuation-token", token));
            }
            let answer = bucket.ask_xml(Method::GET, "", &query, Bytes::new()).await;
            let page: Page = bucket.parse(&answer.map_err(no_bucket)?)?;
            for item in page.contents {
                // Files that Podnest did not put there can have any name, and are left out.
                let Some(name) = item.key.strip_prefix(&bucket.folder) else { continue };
                if check_name(name).is_ok() {
                    files.push(StoredFile {
                        name: name.to_owned(),
                        size: item.size,
                        modified_ms: item.last_modified.timestamp_millis(),
                    });
                }
            }
            if !page.is_truncated {
                return Ok(files);
            }
            // Without the rest, good backups would look as if they were gone.
            next = Some(page.next_continuation_token.ok_or_else(|| bucket.strange())?);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use tokio::io::AsyncReadExt;
    use wiremock::{Mock, MockServer, Request as Asked, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    const SECRET_KEY: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

    fn settings(url: &str) -> Settings {
        Settings::from([
            ("url".into(), Secret::from(url)),
            ("region".into(), Secret::from("eu-test-1")),
            ("bucket".into(), Secret::from("backups")),
            ("folder".into(), Secret::from("podnest/main")),
            ("access_key".into(), Secret::from("AKIAIOSFODNN7EXAMPLE")),
            ("secret_key".into(), Secret::from(SECRET_KEY)),
        ])
    }

    /// Sends and reads in small parts, and does not wait before it tries again.
    fn store(url: &str, part_size: usize) -> S3 {
        let mut bucket = Bucket::new(settings(url)).unwrap();
        bucket.part_size = part_size;
        bucket.piece_size = part_size as u64;
        bucket.pause = Duration::ZERO;
        S3(Arc::new(bucket))
    }

    fn data(bytes: impl Into<Vec<u8>>) -> BoxRead {
        Box::pin(std::io::Cursor::new(bytes.into()))
    }

    /// Gives some bytes and then fails.
    fn cut_off(size: usize) -> BoxRead {
        struct Broken;
        impl tokio::io::AsyncRead for Broken {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Ready(Err(io::Error::other("cut off")))
            }
        }
        Box::pin(data(vec![7; size]).chain(Broken))
    }

    async fn read(store: &S3, name: &str) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await?;
        Ok(bytes)
    }

    async fn names(store: &S3) -> Vec<(String, u64)> {
        let mut files: Vec<_> =
            store.list().await.unwrap().into_iter().map(|file| (file.name, file.size)).collect();
        files.sort();
        files
    }

    /// The Versity gateway, a real S3 server that keeps its files in a folder.
    struct Server {
        container: String,
        url: String,
    }

    impl Server {
        async fn start() -> Self {
            let access = "ROOT_ACCESS_KEY=AKIAIOSFODNN7EXAMPLE";
            let secret = format!("ROOT_SECRET_KEY={SECRET_KEY}");
            let container = docker(&[
                "run",
                "-d",
                "--rm",
                "-p",
                "127.0.0.1::7070",
                "-e",
                access,
                "-e",
                &secret,
                "versity/versitygw:v1.12.0",
                "--region",
                "eu-test-1",
                "posix",
                "/tmp",
            ]);
            let mut server = Self { container, url: String::new() };
            let port = docker(&["port", &server.container, "7070/tcp"]);
            server.url = format!("http://{port}");
            let bucket = store(&server.url, PART_SIZE).0;
            let place = "<CreateBucketConfiguration><LocationConstraint>eu-test-1\
                         </LocationConstraint></CreateBucketConfiguration>";
            for _ in 0..100 {
                if bucket.ask(Method::PUT, "", &[], place.into()).await.is_ok() {
                    return server;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("the S3 server did not start");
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

    async fn unfinished(store: &S3) -> usize {
        store.0.unfinished("podnest/main/").await.unwrap().len()
    }

    #[tokio::test]
    async fn s3_works_against_a_real_server() {
        let server = Server::start().await;
        let store = store(&server.url, 5 * MIB);

        // Small files, and one with the same name.
        assert_eq!(store.put("shop-db/1.dump", data("old")).await.unwrap(), 3);
        assert_eq!(store.put("shop-db/1.dump", data("newer")).await.unwrap(), 5);
        assert_eq!(store.put("empty", data("")).await.unwrap(), 0);
        assert_eq!(read(&store, "shop-db/1.dump").await.unwrap(), b"newer");
        assert_eq!(read(&store, "empty").await.unwrap(), b"");

        // Large files: one that ends inside a part, and one that ends with a part.
        for size in [11 * MIB + 3, 10 * MIB] {
            let large: Vec<u8> = (0..size).map(|i| (i / 7) as u8).collect();
            assert_eq!(store.put("large", data(large.clone())).await.unwrap(), size as u64);
            assert!(read(&store, "large").await.unwrap() == large, "{size}");
        }

        // An upload that is cut off leaves the older file alone and nothing behind.
        for size in [100, 6 * MIB] {
            assert!(store.put("shop-db/1.dump", cut_off(size)).await.is_err());
            assert!(store.put("broken", cut_off(size)).await.is_err());
        }
        assert_eq!(read(&store, "shop-db/1.dump").await.unwrap(), b"newer");
        assert_eq!(unfinished(&store).await, 0);
        let expected = [("empty", 0), ("large", 10 * MIB as u64), ("shop-db/1.dump", 5)];
        assert_eq!(names(&store).await, expected.map(|(name, size)| (name.to_owned(), size)));
        assert!(store.list().await.unwrap()[0].modified_ms > 1_767_225_600_000);

        // What a power cut leaves behind is not offered, and goes away with the file.
        store.0.start("podnest/main/2.dump").await.unwrap();
        store.0.start("podnest/main/2.dump.other").await.unwrap();
        assert_eq!(names(&store).await.len(), 3);
        store.remove("2.dump").await.unwrap();
        assert_eq!(unfinished(&store).await, 1);

        store.remove("large").await.unwrap();
        store.remove("large").await.unwrap();
        assert_eq!(store.get("large").await.err().unwrap().code(), "not_found");

        // Mistakes in the settings.
        let mut wrong = settings(&server.url);
        wrong.insert("secret_key".into(), Secret::from("hunter2"));
        let refused = open::<dyn BackupStore>("s3", wrong).unwrap();
        for error in [
            refused.put("1", data("x")).await.unwrap_err(),
            refused.list().await.unwrap_err(),
            refused.get("empty").await.err().unwrap(),
            refused.remove("empty").await.unwrap_err(),
        ] {
            assert!(error.public_message().contains("S3 storage refused"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
        let mut wrong = settings(&server.url);
        wrong.insert("bucket".into(), Secret::from("nowhere"));
        let nowhere = open::<dyn BackupStore>("s3", wrong).unwrap();
        for error in
            [nowhere.put("1", data("x")).await.unwrap_err(), nowhere.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "bucket"), "{error}");
        }
    }

    /// The example "GET Bucket (List Objects)" in Amazon's documentation of the signature.
    #[test]
    fn a_request_is_signed_as_amazon_describes() {
        let mut bucket = Bucket::new(settings("https://examplebucket.s3.amazonaws.com")).unwrap();
        bucket.region = "us-east-1".into();
        let url = Url::parse("https://examplebucket.s3.amazonaws.com/?max-keys=2&prefix=J");
        let signature = bucket.sign(&Method::GET, &url.unwrap(), "20130524T000000Z", &sha256(b""));
        assert_eq!(
            signature,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;x-amz-content-sha256;x-amz-date, \
             Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        );
    }

    const STARTED: &str = "<InitiateMultipartUploadResult xmlns=\"http://s3.amazonaws.com/doc/\">\
                           <UploadId>up&amp;1</UploadId></InitiateMultipartUploadResult>";
    const FINISHED: &str = "<?xml version=\"1.0\"?>\n<CompleteMultipartUploadResult>\
                            <ETag>\"x\"</ETag></CompleteMultipartUploadResult>";
    const FAILED: &str = "<?xml version=\"1.0\"?>\n<Error><Code>InternalError</Code></Error>";

    /// Accepts a large upload, and ends it with `answer`.
    async fn taking_parts(answer: &str) -> MockServer {
        let server = MockServer::start().await;
        let ok = ResponseTemplate::new(200);
        for (asked, name, answer) in [
            ("POST", "uploads", ok.clone().set_body_string(STARTED)),
            ("POST", "uploadId", ok.clone().set_body_string(answer)),
            ("PUT", "partNumber", ok.insert_header("etag", "\"part\"")),
            ("DELETE", "uploadId", ResponseTemplate::new(204)),
        ] {
            Mock::given(method(asked))
                .and(path("/backups/podnest/main/1.dump"))
                .and(move |request: &Asked| request.url.query_pairs().any(|(key, _)| key == name))
                .respond_with(answer)
                .with_priority(9)
                .mount(&server)
                .await;
        }
        server
    }

    async fn asked(server: &MockServer, method: &str) -> Vec<Asked> {
        let mut requests = server.received_requests().await.unwrap();
        requests.retain(|request| request.method.as_str() == method);
        requests
    }

    #[tokio::test]
    async fn a_large_file_is_sent_in_pieces_while_it_is_read() {
        let server = taking_parts(FINISHED).await;
        let store = store(&server.uri(), 4);
        assert_eq!(store.put("1.dump", data("abcdefghij")).await.unwrap(), 10);
        let parts = asked(&server, "PUT").await;
        let bodies: Vec<_> = parts.iter().map(|part| part.body.as_slice()).collect();
        assert_eq!(bodies, [&b"abcd"[..], b"efgh", b"ij"]);
        assert_eq!(parts[2].url.query(), Some("partNumber=3&uploadId=up%261"));

        // The first pieces are gone before the end is known.
        assert!(store.put("1.dump", cut_off(9)).await.is_err());
        assert_eq!(asked(&server, "PUT").await.len(), 3 + 2);
        assert_eq!(asked(&server, "DELETE").await.len(), 1, "the broken upload was thrown away");
    }

    #[tokio::test]
    async fn an_error_with_the_status_200_is_an_error() {
        for answer in [FAILED, ""] {
            let server = taking_parts(answer).await;
            let error = store(&server.uri(), 4).put("1.dump", data("abcdef")).await.unwrap_err();
            assert!(error.public_message().contains("S3 storage"), "{error}");
            assert_eq!(asked(&server, "DELETE").await.len(), 1);
        }
    }

    #[tokio::test]
    async fn a_short_problem_does_not_end_a_long_upload() {
        let server = taking_parts(FINISHED).await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        assert_eq!(store(&server.uri(), 4).put("1.dump", data("abcdef")).await.unwrap(), 6);
        assert_eq!(asked(&server, "PUT").await.len(), 4);
    }

    #[tokio::test]
    async fn a_lasting_problem_ends_the_upload() {
        let server = taking_parts(FINISHED).await;
        Mock::given(method("PUT")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        assert!(store(&server.uri(), 4).put("1.dump", data("abcdef")).await.is_err());
        assert_eq!(asked(&server, "PUT").await.len(), TRIES as usize);
        assert_eq!(asked(&server, "DELETE").await.len(), 1);
    }

    #[tokio::test]
    async fn a_file_with_too_many_parts_is_explained() {
        let server = taking_parts(FINISHED).await;
        let bucket = store(&server.uri(), 4);
        let error = bucket.0.send_part("podnest/main/1.dump", "up&1", MAX_PARTS + 1, Bytes::new());
        let error = error.await.unwrap_err();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "part_size_mb"));
        assert!(asked(&server, "PUT").await.is_empty());
    }

    fn page(names: &[&str], end: &str) -> ResponseTemplate {
        let files = names.iter().map(|name| {
            format!(
                "<Contents><Key>podnest/main/{name}</Key><Size>5</Size>\
                 <LastModified>2027-01-04T03:00:00.250Z</LastModified></Contents>"
            )
        });
        ResponseTemplate::new(200).set_body_string(format!(
            "<?xml version=\"1.0\"?><ListBucketResult>{}{end}</ListBucketResult>",
            files.collect::<String>()
        ))
    }

    const MORE: &str = "<IsTruncated>true</IsTruncated>\
                        <NextContinuationToken>a+b/c=</NextContinuationToken>";

    #[tokio::test]
    async fn every_page_is_listed() {
        let server = MockServer::start().await;
        Mock::given(query_param("continuation-token", "a+b/c="))
            .respond_with(page(&["b/2"], "<IsTruncated>false</IsTruncated>"))
            .mount(&server)
            .await;
        Mock::given(query_param("prefix", "podnest/main/"))
            .respond_with(page(&["1", "", ".hidden", "not ours &amp; odd"], MORE))
            .with_priority(9)
            .mount(&server)
            .await;
        let files = store(&server.uri(), 4).list().await.unwrap();
        let file =
            |name: &str| StoredFile { name: name.into(), size: 5, modified_ms: 1_799_031_600_250 };
        assert_eq!(files, [file("1"), file("b/2")]);
    }

    #[tokio::test]
    async fn a_list_that_is_not_whole_is_an_error() {
        // Otherwise good backups would look as if they were gone.
        for answer in [
            page(&["1"], "<IsTruncated>true</IsTruncated>"),
            ResponseTemplate::new(200).set_body_string("<html>Welcome</html>"),
            ResponseTemplate::new(200).set_body_string("<ListBucketResult><Contents>"),
        ] {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(answer).mount(&server).await;
            assert!(store(&server.uri(), 4).list().await.is_err());
        }
    }

    /// Holds a file of ten bytes, and answers the requests for its pieces with `piece`.
    async fn holding(piece: impl wiremock::Respond + 'static) -> MockServer {
        let server = MockServer::start().await;
        let about = ResponseTemplate::new(200)
            .insert_header("etag", "\"v1\"")
            .set_body_bytes(*b"0123456789");
        Mock::given(method("HEAD")).respond_with(about).mount(&server).await;
        Mock::given(method("GET"))
            .and(header("if-match", "\"v1\""))
            .respond_with(piece)
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_download_goes_on_after_a_short_problem() {
        let count = AtomicUsize::new(0);
        let server = holding(move |request: &Asked| {
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                return ResponseTemplate::new(503);
            }
            let range = request.headers["range"].to_str().unwrap().strip_prefix("bytes=").unwrap();
            let (from, to) = range.split_once('-').unwrap();
            let range = from.parse::<usize>().unwrap()..=to.parse().unwrap();
            ResponseTemplate::new(206).set_body_bytes(&b"0123456789"[range])
        })
        .await;
        assert_eq!(read(&store(&server.uri(), 4), "1.dump").await.unwrap(), b"0123456789");
        assert_eq!(asked(&server, "GET").await.len(), 4);
    }

    #[tokio::test]
    async fn a_download_that_is_not_whole_is_an_error() {
        for answer in [
            ResponseTemplate::new(206).set_body_string("012"),
            ResponseTemplate::new(200).set_body_string("0123456789"),
            ResponseTemplate::new(412),
        ] {
            let server = holding(answer).await;
            assert!(read(&store(&server.uri(), 4), "1.dump").await.is_err());
        }
    }

    #[tokio::test]
    async fn names_cannot_leave_the_folder() {
        let server = MockServer::start().await;
        let store = store(&server.uri(), 4);
        assert!(store.put("../x", data("x")).await.is_err());
        assert!(store.get("../x").await.is_err());
        assert!(store.remove("/x").await.is_err());
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn mistakes_in_the_settings_are_named() {
        for (field, value) in [
            ("bucket", "a/b"),
            ("bucket", "my bucket"),
            ("folder", "../x"),
            ("part_size_mb", "4"),
            ("part_size_mb", "many"),
            ("url", "s3.example.com"),
        ] {
            let mut settings = settings("https://s3.example.com");
            settings.insert(field.into(), Secret::from(value));
            let error = open::<dyn BackupStore>("s3", settings).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error}");
        }
    }

    #[test]
    fn amazon_needs_a_region_but_no_address() {
        let mut settings = settings("");
        settings.remove("url");
        settings.insert("folder".into(), Secret::from("/"));
        let bucket = Bucket::new(settings.clone()).unwrap();
        assert_eq!(bucket.url.as_str(), "https://s3.eu-test-1.amazonaws.com/");
        assert_eq!(bucket.folder, "");
        settings.remove("region");
        let error = open::<dyn BackupStore>("s3", settings).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "region"), "{error}");
    }
}
