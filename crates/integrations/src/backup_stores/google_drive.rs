//! A folder in Google Drive: <https://developers.google.com/workspace/drive/api>
//!
//! There are two ways to sign in. A person's own Drive needs their own Google app and a refresh
//! token, and Podnest then sees only the files it made. A service account has no room of its own,
//! so it needs a folder in a shared drive of a company.
//!
//! A large file is sent in pieces (a "resumable upload") and shows up only once it is complete.
//! Google has no list of unfinished uploads, so what a crash leaves behind cannot be removed by
//! Podnest. Google throws it away after a week.

use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use futures_util::stream;
use podnest_core::{Error, OrInternal, Result, Secret};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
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
        id: "google_drive",
        name: "Google Drive",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "folder",
                "Folder name",
                "For your own Drive. Podnest makes a folder with this name and sees no other \
                 files. If empty, it is podnest-backups.",
            )
            .optional(),
            Field::text(
                "client_id",
                "Client ID",
                "For your own Drive: the ID of a \"Web application\" client that you made in \
                 Google Cloud, with the Drive API switched on and the app published.",
            )
            .optional(),
            Field::secret(
                "client_secret",
                "Client secret",
                "For your own Drive: the secret of the same client.",
            )
            .optional(),
            Field::secret(
                "refresh_token",
                "Refresh token",
                "For your own Drive: made with your client for the scope \
                 https://www.googleapis.com/auth/drive.file, for example in Google's OAuth \
                 Playground.",
            )
            .optional(),
            Field::secret(
                "service_account_key",
                "Service account key",
                "For a company's shared drive, instead of the three fields above: the whole \
                 content of the key's JSON file.",
            )
            .optional(),
            Field::text(
                "folder_id",
                "Folder ID",
                "With a service account: a folder in a shared drive that the account may manage. \
                 The ID is the last part of the folder's web address. Give the account no other \
                 files.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Drive(Arc::new(Account::new(settings)?)))),
    }
}

const API: &str = "https://www.googleapis.com";
/// The key's file names an address too, but a changed file could have the proof sent elsewhere.
const TOKENS: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_FOLDER: &str = "podnest-backups";
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";
/// Two such pieces are held in memory. Google wants a multiple of 256 KiB.
const CHUNK_SIZE: usize = 16 * 1024 * 1024;
/// How much is asked for at once when reading.
const PIECE_SIZE: u64 = 8 * 1024 * 1024;
/// How often a request is sent before giving up.
const TRIES: u32 = 5;

struct Drive(Arc<Account>);

struct Account {
    http: Http,
    login: Login,
    place: Place,
    api: Url,
    tokens: Url,
    /// The access token and when to get a new one.
    token: Mutex<Option<(Secret, Instant)>>,
    chunk_size: usize,
    piece_size: u64,
    /// The wait before the second try. It doubles each time.
    pause: Duration,
}

enum Login {
    Person { client_id: Secret, client_secret: Secret, refresh_token: Secret },
    Service { email: String, key_id: Option<String>, key: Box<RsaKeyPair> },
}

enum Place {
    /// A folder that Podnest makes in a person's own Drive.
    Named(String),
    /// A folder of a shared drive.
    Id(String),
}

/// The folders that hold the backups, and the shared drive they are in.
struct Folders {
    ids: Vec<String>,
    drive: Option<String>,
}

#[derive(Deserialize)]
struct KeyFile {
    client_email: String,
    private_key_id: Option<String>,
    private_key: Secret,
}

#[derive(Deserialize)]
struct Token {
    access_token: Secret,
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    files: Vec<Item>,
    next_page_token: Option<String>,
    #[serde(default)]
    incomplete_search: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    #[serde(default)]
    name: String,
    /// Google writes numbers this large as text.
    size: Option<String>,
    modified_time: Option<DateTime<Utc>>,
    mime_type: Option<String>,
    drive_id: Option<String>,
    #[serde(default)]
    trashed: bool,
}

impl Item {
    fn bytes(&self) -> Option<u64> {
        self.size.as_ref()?.parse().ok()
    }
}

impl Account {
    fn new(mut settings: Settings) -> Result<Self> {
        // As they are sent, so that `Http` finds them in errors.
        for value in settings.values_mut() {
            *value = value.expose().trim().into();
        }
        let person = ["client_id", "client_secret", "refresh_token"];
        let has_person = person.iter().any(|id| settings.contains_key(*id));
        let (login, place) = match settings.optional("service_account_key") {
            Some(_) if has_person => {
                let message = "Fill in either a service account key or the client, not both.";
                return Err(Error::invalid("service_account_key", message));
            }
            Some(file) => {
                let folder = settings.need("folder_id")?.expose().to_owned();
                let allowed = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
                if !folder.bytes().all(allowed) {
                    let message = "A folder ID has only letters, digits, - and _.";
                    return Err(Error::invalid("folder_id", message));
                }
                (service_account(&file)?, Place::Id(folder))
            }
            None => {
                let login = Login::Person {
                    client_id: settings.need("client_id")?,
                    client_secret: settings.need("client_secret")?,
                    refresh_token: settings.need("refresh_token")?,
                };
                let folder = settings.optional("folder");
                let folder =
                    folder.map_or_else(|| DEFAULT_FOLDER.into(), |f| f.expose().to_owned());
                if check_name(&folder).is_err() || folder.contains('/') {
                    let message = "Only letters, digits, dots, - and _ are allowed here.";
                    return Err(Error::invalid("folder", message));
                }
                (login, Place::Named(folder))
            }
        };
        Ok(Self {
            http: Http::new("Google Drive", &settings)?,
            login,
            place,
            api: Url::parse(API).internal()?,
            tokens: Url::parse(TOKENS).internal()?,
            token: Mutex::new(None),
            chunk_size: CHUNK_SIZE,
            piece_size: PIECE_SIZE,
            pause: Duration::from_secs(1),
        })
    }

    async fn access_token(&self) -> Result<Secret> {
        if let Some((token, until)) = &*self.token.lock().unwrap()
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let proof;
        let (form, field): (Vec<(&str, &str)>, _) = match &self.login {
            Login::Person { client_id, client_secret, refresh_token } => (
                vec![
                    ("grant_type", "refresh_token"),
                    ("client_id", client_id.expose()),
                    ("client_secret", client_secret.expose()),
                    ("refresh_token", refresh_token.expose()),
                ],
                "refresh_token",
            ),
            Login::Service { email, key_id, key } => {
                proof = sign(email, key_id.as_deref(), key)?;
                (
                    vec![
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", proof.expose()),
                    ],
                    "service_account_key",
                )
            }
        };
        let request = self.http.post(self.tokens.clone()).form(&form);
        let request = request.build().map_err(|error| self.http.failed(error))?;
        let answer = self.http.ask(request).await?;
        let status = answer.status();
        if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED) {
            let message = "Google does not accept this sign-in. Check the fields, or make a new \
                           refresh token or key.";
            return Err(Error::invalid(field, message));
        }
        if !status.is_success() {
            return Err(self.http.answered(status, ""));
        }
        let token: Token = self.read(answer).await?;
        // A few minutes early, so that it does not end in the middle of a request.
        let lives = Duration::from_secs(token.expires_in.unwrap_or(300).saturating_sub(300));
        let until = Instant::now() + lives;
        *self.token.lock().unwrap() = Some((token.access_token.clone(), until));
        Ok(token.access_token)
    }

    fn url(&self, parts: &[&str]) -> Result<Url> {
        let mut url = join(&self.api, parts.iter().copied())?;
        url.query_pairs_mut().append_pair("supportsAllDrives", "true");
        Ok(url)
    }

    fn files(&self) -> Result<Url> {
        self.url(&["drive", "v3", "files"])
    }

    fn file(&self, id: &str) -> Result<Url> {
        self.url(&["drive", "v3", "files", id])
    }

    async fn request(&self, method: Method, url: Url) -> Result<RequestBuilder> {
        let token = self.access_token().await?;
        Ok(self.http.request(method, url).bearer_auth(token.expose()))
    }

    /// Sends a request and tries again after a problem that can pass.
    async fn send(
        &self,
        method: Method,
        url: Url,
        with: impl Fn(RequestBuilder) -> RequestBuilder,
    ) -> Result<Response> {
        self.retry(|| async {
            let request = with(self.request(method.clone(), url.clone()).await?);
            let request = request.build().map_err(|error| self.http.failed(error))?;
            let answer = self.http.ask(request).await?;
            if answer.status().is_success() {
                return Ok(answer);
            }
            Err(self.refusal(answer).await)
        })
        .await
    }

    /// What an answer that is an error means. A `Conflict` can pass.
    async fn refusal(&self, answer: Response) -> Error {
        let status = answer.status();
        // Google says why in words of its own, and only those are looked at.
        let body: Value = self.read(answer).await.unwrap_or_default();
        let reason = body.pointer("/error/errors/0/reason").and_then(Value::as_str);
        match (status, reason.unwrap_or_default()) {
            (_, "rateLimitExceeded" | "userRateLimitExceeded") => {
                self.http.error("wants fewer requests. Try again later.")
            }
            (_, "storageQuotaExceeded") => Error::invalid(
                "connection",
                "Google Drive has no room left. A service account needs a folder in a shared \
                 drive.",
            ),
            (StatusCode::UNAUTHORIZED, _) => {
                // The token may have been taken back before its time.
                *self.token.lock().unwrap() = None;
                refused()
            }
            (StatusCode::FORBIDDEN, _) => refused(),
            (StatusCode::NOT_FOUND, _) => Error::not_found("item at Google Drive"),
            _ => self.http.answered(status, ""),
        }
    }

    async fn read<T: DeserializeOwned>(&self, answer: Response) -> Result<T> {
        let bytes = self.http.body(answer).await?;
        // The error of serde can quote the answer, so it is left out.
        serde_json::from_slice(&bytes).map_err(|_| self.strange())
    }

    fn strange(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand.")
    }

    async fn retry<T, F>(&self, action: impl Fn() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let mut pause = self.pause;
        for _ in 1..TRIES {
            match action().await {
                Err(Error::Conflict { .. }) => tokio::time::sleep(pause).await,
                result => return result,
            }
            pause *= 2;
        }
        action().await
    }

    /// Every file that fits the question, from all pages.
    async fn search(&self, question: &str, drive: Option<&str>) -> Result<Vec<Item>> {
        const FIELDS: &str = "nextPageToken,incompleteSearch,\
                              files(id,name,size,modifiedTime,mimeType)";
        let mut found = Vec::new();
        let mut next: Option<String> = None;
        let mut pages = 0;
        loop {
            let mut url = self.files()?;
            {
                let mut query = url.query_pairs_mut();
                query
                    .append_pair("q", question)
                    .append_pair("fields", FIELDS)
                    .append_pair("pageSize", "1000")
                    .append_pair("includeItemsFromAllDrives", "true");
                if let Some(drive) = drive {
                    query.append_pair("corpora", "drive").append_pair("driveId", drive);
                }
                if let Some(next) = &next {
                    query.append_pair("pageToken", next);
                }
            }
            let answer = self.send(Method::GET, url, |request| request).await?;
            let page: Page = self.read(answer).await?;
            // Without the rest, good backups would look as if they were gone.
            if page.incomplete_search {
                return Err(self.http.error("could not look through all files. Try again later."));
            }
            found.extend(page.files);
            pages += 1;
            self.http.check_length(pages, found.len())?;
            match page.next_page_token {
                Some(token) => next = Some(token),
                None => return Ok(found),
            }
        }
    }

    async fn folders(&self) -> Result<Folders> {
        match &self.place {
            Place::Named(name) => {
                let question =
                    format!("name = '{name}' and mimeType = '{FOLDER_TYPE}' and trashed = false");
                let found = self.search(&question, None).await?;
                let mut ids: Vec<_> = found.into_iter().map(|folder| folder.id).collect();
                // Two uploads at once can make two folders. Both are read, one is written to.
                ids.sort();
                Ok(Folders { ids, drive: None })
            }
            Place::Id(id) => {
                let mut url = self.file(id)?;
                url.query_pairs_mut().append_pair("fields", "id,mimeType,driveId,trashed");
                let gone = || {
                    Error::invalid(
                        "folder_id",
                        "The folder is not there, or the service account may not see it.",
                    )
                };
                let answer = self.send(Method::GET, url, |request| request).await;
                let answer = answer.map_err(|error| match error {
                    Error::NotFound { .. } => gone(),
                    error => error,
                })?;
                let folder: Item = self.read(answer).await?;
                if folder.trashed || folder.mime_type.as_deref() != Some(FOLDER_TYPE) {
                    return Err(gone());
                }
                if folder.drive_id.is_none() {
                    let message = "This folder must be in a shared drive, because a service \
                                   account has no room of its own.";
                    return Err(Error::invalid("folder_id", message));
                }
                Ok(Folders { ids: vec![folder.id], drive: folder.drive_id })
            }
        }
    }

    /// The folder that new backups go to. A person's own one is made if it is not there.
    async fn upload_folder(&self) -> Result<Folders> {
        let mut folders = self.folders().await?;
        if folders.ids.is_empty()
            && let Place::Named(name) = &self.place
        {
            let about = json!({ "name": name, "mimeType": FOLDER_TYPE });
            let answer = self.send(Method::POST, self.files()?, |r| r.json(&about)).await?;
            folders.ids.push(self.read::<Item>(answer).await?.id);
        }
        Ok(folders)
    }

    /// The files of this name, the newest first.
    async fn named(&self, folders: &Folders, name: &str) -> Result<Vec<Item>> {
        let mut found = Vec::new();
        for folder in &folders.ids {
            let question = format!(
                "'{folder}' in parents and name = '{name}' and mimeType != '{FOLDER_TYPE}' and \
                 trashed = false"
            );
            found.extend(self.search(&question, folders.drive.as_deref()).await?);
        }
        found.sort_by_key(|file| std::cmp::Reverse(file.modified_time));
        Ok(found)
    }

    async fn delete(&self, id: &str) -> Result<()> {
        let result = match self.send(Method::DELETE, self.file(id)?, |request| request).await {
            // In a shared drive only a manager may delete for good. Others move it to the bin,
            // which Google empties after 30 days.
            Err(Error::Invalid { .. }) if matches!(self.place, Place::Id(_)) => {
                let trashed = json!({ "trashed": true });
                self.send(Method::PATCH, self.file(id)?, |r| r.json(&trashed)).await
            }
            result => result,
        };
        match result {
            Ok(_) | Err(Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Begins an upload and returns the address to send the file to.
    async fn start(&self, folder: &str, name: &str) -> Result<Url> {
        let mut url = self.url(&["upload", "drive", "v3", "files"])?;
        url.query_pairs_mut()
            .append_pair("uploadType", "resumable")
            .append_pair("fields", "id,size");
        let about = json!({ "name": name, "parents": [folder] });
        let answer = self.send(Method::POST, url, |request| request.json(&about)).await?;
        let session = answer.headers().get("location").and_then(|place| place.to_str().ok());
        let session = session.and_then(|place| Url::parse(place).ok());
        // The token goes with every piece, so it must not leave Google.
        session.filter(|url| url.origin() == self.api.origin()).ok_or_else(|| self.strange())
    }

    /// One request of an upload. `Ok(Err(n))` means that Google has `n` bytes and wants more.
    async fn put_range(
        &self,
        session: &Url,
        range: String,
        body: Bytes,
    ) -> Result<std::result::Result<Item, u64>> {
        // A slow line still gets 50 KB a second through.
        let patience = Duration::from_secs(120 + body.len() as u64 / 50_000);
        let request = self.request(Method::PUT, session.clone()).await?;
        let request = request
            .timeout(patience)
            .header("content-range", range)
            .header("content-length", body.len())
            .body(body);
        let request = request.build().map_err(|error| self.http.failed(error))?;
        let answer = self.http.ask(request).await?;
        match answer.status() {
            StatusCode::OK | StatusCode::CREATED => Ok(Ok(self.read(answer).await?)),
            StatusCode::PERMANENT_REDIRECT => {
                // "bytes=0-42" means 43 bytes. Without it, nothing arrived.
                let range = answer.headers().get("range").and_then(|range| range.to_str().ok());
                let end = range.and_then(|range| range.rsplit_once('-')?.1.parse::<u64>().ok());
                Ok(Err(end.map_or(0, |end| end + 1)))
            }
            _ => Err(self.refusal(answer).await),
        }
    }

    /// Sends the bytes that begin at `start`. `total` is known with the last piece only, and the
    /// file is then returned.
    async fn send_chunk(
        &self,
        session: &Url,
        start: u64,
        chunk: &Bytes,
        total: Option<u64>,
    ) -> Result<Option<Item>> {
        let end = start + chunk.len() as u64;
        let size = total.map_or_else(|| "*".to_owned(), |total| total.to_string());
        let mut have = start;
        let mut failures = 0;
        let mut ask_first = false;
        let mut pause = self.pause;
        loop {
            let (range, body) = if ask_first || have == end {
                (format!("bytes */{size}"), Bytes::new())
            } else {
                let body = chunk.slice((have - start) as usize..);
                (format!("bytes {have}-{}/{size}", end - 1), body)
            };
            match self.put_range(session, range, body).await {
                Ok(Ok(file)) => return Ok(Some(file)),
                Ok(Err(received)) => {
                    if received < start || received > end {
                        return Err(self.http.error("lost a part of the backup on the way."));
                    }
                    if received == end && total.is_none() {
                        return Ok(None);
                    }
                    if received <= have && !ask_first {
                        failures += 1;
                    }
                    have = received;
                    ask_first = false;
                }
                // After a break, Google says how much arrived.
                Err(Error::Conflict { .. }) if failures + 1 < TRIES => {
                    failures += 1;
                    ask_first = true;
                    tokio::time::sleep(pause).await;
                    pause *= 2;
                }
                Err(error) => return Err(error),
            }
            if failures >= TRIES {
                return Err(self.http.error("did not take the backup."));
            }
        }
    }

    /// Sends the whole file and returns it as Google saved it, with the number of bytes sent.
    async fn upload(&self, session: &Url, mut data: BoxRead) -> Result<(Item, u64)> {
        let mut chunk = read_chunk(&mut data, self.chunk_size).await?;
        let mut sent = 0;
        loop {
            // Whether this is the last piece is known only once the next one was read.
            let next = if chunk.len() < self.chunk_size {
                Bytes::new()
            } else {
                read_chunk(&mut data, self.chunk_size).await?
            };
            let start = sent;
            sent += chunk.len() as u64;
            let total = next.is_empty().then_some(sent);
            match self.send_chunk(session, start, &chunk, total).await? {
                Some(file) if total.is_some() => return Ok((file, sent)),
                None if total.is_none() => chunk = next,
                _ => return Err(self.strange()),
            }
        }
    }
}

fn refused() -> Error {
    Error::invalid(
        "connection",
        "Google Drive refused the sign-in details. Check that they are right and allow this.",
    )
}

fn service_account(file: &Secret) -> Result<Login> {
    // The errors of both can quote the file, so they are left out.
    let wrong = || {
        Error::invalid(
            "service_account_key",
            "This is not the key of a service account. Paste the whole content of the JSON file \
             from Google.",
        )
    };
    let file: KeyFile = serde_json::from_str(file.expose()).map_err(|_| wrong())?;
    let pem = file.private_key.expose().split_once("-----BEGIN PRIVATE KEY-----");
    let body: String = pem
        .and_then(|(_, body)| body.split_once("-----END"))
        .ok_or_else(wrong)?
        .0
        .split_whitespace()
        .collect();
    let der = BASE64_STANDARD.decode(body).map_err(|_| wrong())?;
    let key = Box::new(RsaKeyPair::from_pkcs8(&der).map_err(|_| wrong())?);
    Ok(Login::Service { email: file.client_email, key_id: file.private_key_id, key })
}

/// Proves that the service account itself asks.
fn sign(email: &str, key_id: Option<&str>, key: &RsaKeyPair) -> Result<Secret> {
    let encode = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut head = json!({ "alg": "RS256", "typ": "JWT" });
    if let Some(id) = key_id {
        head["kid"] = json!(id);
    }
    // A minute in the past, in case the clocks differ.
    let claims = json!({
        "iss": email,
        "scope": "https://www.googleapis.com/auth/drive",
        "aud": TOKENS,
        "iat": now.saturating_sub(60),
        "exp": now + 50 * 60,
    });
    let signed = format!("{}.{}", encode(head), encode(claims));
    let mut signature = vec![0; key.public_modulus_len()];
    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature)
        .map_err(|_| Error::Internal(anyhow::anyhow!("could not sign for Google")))?;
    Ok(format!("{signed}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature)).into())
}

/// Reads until the piece is full. It is only shorter, or empty, at the end of the data.
async fn read_chunk(data: &mut BoxRead, size: usize) -> io::Result<Bytes> {
    let mut chunk = BytesMut::with_capacity(size);
    while chunk.len() < size {
        let missing = (size - chunk.len()) as u64;
        if data.take(missing).read_buf(&mut chunk).await? == 0 {
            break;
        }
    }
    Ok(chunk.freeze())
}

#[async_trait]
impl BackupStore for Drive {
    async fn put(&self, name: &str, data: BoxRead) -> Result<u64> {
        check_name(name)?;
        let account = &self.0;
        let folders = account.upload_folder().await?;
        let folder = folders.ids.first().ok_or_else(|| account.strange())?;
        let session = account.start(folder, name).await?;
        let (file, sent) = match account.upload(&session, data).await {
            Ok(saved) => saved,
            Err(error) => {
                // It never shows up, and this frees it at once. Google answers 499 when done.
                if let Ok(request) = account.request(Method::DELETE, session).await
                    && let Ok(request) = request.build()
                {
                    account.http.ask(request).await.ok();
                }
                return Err(error);
            }
        };
        if file.bytes() != Some(sent) {
            account.delete(&file.id).await.ok();
            return Err(account.http.error("did not save the whole backup."));
        }
        // Drive keeps files of the same name side by side. The older ones are removed now; until
        // then, and if this fails, the newest one counts.
        if let Ok(all) = account.named(&folders, name).await {
            for old in all.iter().filter(|other| other.id != file.id) {
                account.delete(&old.id).await.ok();
            }
        }
        Ok(sent)
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        check_name(name)?;
        let account = self.0.clone();
        let folders = account.folders().await?;
        let file = account.named(&folders, name).await?.into_iter().next();
        let file = file.ok_or_else(|| Error::not_found("backup"))?;
        let size = file.bytes().ok_or_else(|| account.strange())?;
        let mut url = account.file(&file.id)?;
        url.query_pairs_mut().append_pair("alt", "media");

        // In pieces, so that a short problem does not end the restore of a large backup. What a
        // file's id holds never changes, because Podnest always makes a new file.
        let pieces = stream::try_unfold(0, move |from| {
            let (account, url) = (account.clone(), url.clone());
            async move {
                if from == size {
                    return Ok(None);
                }
                let to = size.min(from + account.piece_size);
                let bytes = account.piece(url, from, to).await.map_err(io::Error::other)?;
                Ok::<_, io::Error>(Some((bytes, to)))
            }
        });
        Ok(Box::pin(StreamReader::new(Box::pin(pieces))))
    }

    async fn remove(&self, name: &str) -> Result<()> {
        check_name(name)?;
        let account = &self.0;
        let folders = account.folders().await?;
        for file in account.named(&folders, name).await? {
            account.delete(&file.id).await?;
        }
        Ok(())
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        let account = &self.0;
        let folders = account.folders().await?;
        let mut files = BTreeMap::<String, StoredFile>::new();
        for folder in &folders.ids {
            let question = format!(
                "'{folder}' in parents and mimeType != '{FOLDER_TYPE}' and trashed = false"
            );
            for item in account.search(&question, folders.drive.as_deref()).await? {
                // Files that Podnest did not put there can have any name, and are left out.
                if check_name(&item.name).is_err() {
                    continue;
                }
                let (Some(size), Some(modified)) = (item.bytes(), item.modified_time) else {
                    continue;
                };
                let modified_ms = modified.timestamp_millis();
                if files.get(&item.name).is_none_or(|file| file.modified_ms < modified_ms) {
                    let file = StoredFile { name: item.name.clone(), size, modified_ms };
                    files.insert(item.name, file);
                }
            }
        }
        Ok(files.into_values().collect())
    }
}

impl Account {
    /// The bytes from `from` up to, but not including, `to`.
    async fn piece(&self, url: Url, from: u64, to: u64) -> Result<Bytes> {
        let range = format!("bytes={from}-{}", to - 1);
        let patience = Duration::from_secs(60 + (to - from) / 50_000);
        let answer =
            self.send(Method::GET, url, |r| r.header("range", &range).timeout(patience)).await?;
        if answer.content_length().is_some_and(|size| size != to - from) {
            return Err(self.http.error("sent another part of the backup than asked for."));
        }
        let bytes = self.http.up_to(answer, (to - from) as usize).await?;
        if bytes.len() as u64 != to - from {
            return Err(self.http.error("sent only a part of the backup."));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::KeySize,
    };
    use tokio::io::AsyncReadExt;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

    use super::*;
    use crate::open;

    const CHUNK: usize = 256 * 1024;

    #[derive(Clone, Default)]
    struct File {
        name: String,
        parent: String,
        folder: bool,
        data: Vec<u8>,
        /// Also the time it was made, in seconds.
        number: u32,
        trashed: bool,
    }

    #[derive(Default)]
    struct State {
        files: BTreeMap<String, File>,
        /// Unfinished uploads by number.
        uploads: BTreeMap<String, File>,
        made: u32,
        asked: Vec<String>,
        /// How many of the next pieces are half lost, with an error.
        breaks: u32,
        /// Only managers may delete for good.
        no_delete: bool,
    }

    /// The parts of Google Drive that Podnest uses.
    #[derive(Clone, Default)]
    struct StandIn(Arc<Mutex<State>>);

    impl StandIn {
        async fn start(&self) -> MockServer {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(self.clone()).mount(&server).await;
            server
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap()
        }

        /// The names of the files that are not folders and not in the bin.
        fn names(&self) -> Vec<String> {
            let state = self.state();
            let files = state.files.values().filter(|file| !file.folder && !file.trashed);
            let mut names: Vec<_> = files.map(|file| file.name.clone()).collect();
            names.sort();
            names
        }

        /// A folder of a shared drive, or a file in it.
        fn add(&self, id: &str, file: File) {
            self.state().files.insert(id.to_owned(), file);
        }
    }

    impl State {
        fn create(&mut self, mut file: File) -> String {
            self.made += 1;
            file.number = self.made;
            let id = format!("id{}", self.made);
            self.files.insert(id.clone(), file);
            id
        }
    }

    fn about(id: &str, file: &File) -> Value {
        let kind = if file.folder { FOLDER_TYPE } else { "application/octet-stream" };
        let mut about = json!({
            "id": id,
            "name": file.name,
            "mimeType": kind,
            "trashed": file.trashed,
            "modifiedTime": format!("2027-01-04T00:00:{:02}Z", file.number % 60),
        });
        if !file.folder {
            about["size"] = json!(file.data.len().to_string());
        }
        if file.parent == "shared" || id == "shared" {
            about["driveId"] = json!("drive1");
        }
        about
    }

    fn error(status: u16, reason: &str) -> ResponseTemplate {
        ResponseTemplate::new(status)
            .set_body_json(json!({ "error": { "errors": [{ "reason": reason }] } }))
    }

    /// Whether a file fits a question such as `'a' in parents and name = 'b'`.
    fn fits(file: &File, question: &str) -> bool {
        question.split(" and ").all(|part| {
            let quoted = part.split('\'').nth(1).unwrap_or_default();
            if part.ends_with("in parents") {
                file.parent == quoted
            } else if part.starts_with("name = ") {
                file.name == quoted
            } else if part.starts_with("mimeType = ") {
                file.folder
            } else if part.starts_with("mimeType != ") {
                !file.folder
            } else {
                assert_eq!(part, "trashed = false");
                !file.trashed
            }
        })
    }

    impl Respond for StandIn {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let mut state = self.state();
            let path = request.url.path().to_owned();
            let method = request.method.as_str();
            let query: BTreeMap<_, _> = request.url.query_pairs().into_owned().collect();
            let header = |name| request.headers.get(name).map(|value| value.to_str().unwrap());
            state.asked.push(format!("{method} {path}"));
            if path == "/token" {
                let body = String::from_utf8_lossy(&request.body);
                return if body.contains("refresh_token=hunter2") || body.contains("jwt-bearer") {
                    let token = json!({ "access_token": "access-1", "expires_in": 3599 });
                    ResponseTemplate::new(200).set_body_json(token)
                } else {
                    error(400, "invalid_grant")
                };
            }
            if header("authorization") != Some("Bearer access-1") {
                return error(401, "authError");
            }
            if let Some(number) = path.strip_prefix("/session/") {
                return send_piece(&mut state, request, number);
            }
            if path == "/upload/drive/v3/files" {
                let about: Value = serde_json::from_slice(&request.body).unwrap();
                state.made += 1;
                let number = state.made.to_string();
                let file = File {
                    name: about["name"].as_str().unwrap().into(),
                    parent: about["parents"][0].as_str().unwrap().into(),
                    ..File::default()
                };
                state.uploads.insert(number.clone(), file);
                let base = format!("http://{}", header("host").unwrap());
                return ResponseTemplate::new(200)
                    .insert_header("location", format!("{base}/session/{number}"));
            }
            assert_eq!(query["supportsAllDrives"], "true");
            let id = path.strip_prefix("/drive/v3/files").unwrap().trim_start_matches('/');
            match (method, id) {
                ("GET", "") => {
                    // Two on each page.
                    let skip: usize =
                        query.get("pageToken").map_or(0, |page| page.parse().unwrap());
                    let found: Vec<_> = (state.files.iter())
                        .filter(|(_, file)| fits(file, &query["q"]))
                        .map(|(id, file)| about(id, file))
                        .collect();
                    let mut page =
                        json!({ "files": found.iter().skip(skip).take(2).collect::<Vec<_>>() });
                    if skip + 2 < found.len() {
                        page["nextPageToken"] = json!((skip + 2).to_string());
                    }
                    ResponseTemplate::new(200).set_body_json(page)
                }
                ("POST", "") => {
                    let asked: Value = serde_json::from_slice(&request.body).unwrap();
                    let folder = File {
                        name: asked["name"].as_str().unwrap().into(),
                        parent: "root".into(),
                        folder: true,
                        ..File::default()
                    };
                    let id = state.create(folder.clone());
                    ResponseTemplate::new(200).set_body_json(about(&id, &folder))
                }
                ("GET", id) => match state.files.get(id) {
                    Some(file) if query.contains_key("alt") => {
                        let range = header("range").unwrap().strip_prefix("bytes=").unwrap();
                        let (from, to) = range.split_once('-').unwrap();
                        let part = from.parse().unwrap()..=to.parse().unwrap();
                        ResponseTemplate::new(206).set_body_bytes(file.data[part].to_vec())
                    }
                    Some(file) => ResponseTemplate::new(200).set_body_json(about(id, file)),
                    None => error(404, "notFound"),
                },
                ("DELETE", _) if state.no_delete => error(403, "insufficientFilePermissions"),
                ("DELETE", id) => match state.files.remove(id) {
                    Some(_) => ResponseTemplate::new(204),
                    None => error(404, "notFound"),
                },
                ("PATCH", id) => {
                    state.files.get_mut(id).unwrap().trashed = true;
                    ResponseTemplate::new(200).set_body_json(json!({ "id": id }))
                }
                _ => error(404, "notFound"),
            }
        }
    }

    fn send_piece(state: &mut State, request: &Request, number: &str) -> ResponseTemplate {
        if request.method.as_str() == "DELETE" {
            state.uploads.remove(number);
            return ResponseTemplate::new(499);
        }
        let range = request.headers.get("content-range").unwrap().to_str().unwrap();
        let (bytes, total) = range.strip_prefix("bytes ").unwrap().split_once('/').unwrap();
        let broken = state.breaks > 0 && !request.body.is_empty();
        let Some(upload) = state.uploads.get_mut(number) else { return error(404, "notFound") };
        if let Some((from, _)) = bytes.split_once('-') {
            assert_eq!(from.parse::<usize>().unwrap(), upload.data.len(), "{range}");
            let kept = if broken { request.body.len() / 2 } else { request.body.len() };
            upload.data.extend_from_slice(&request.body[..kept]);
        }
        if broken {
            state.breaks -= 1;
            return error(503, "backendError");
        }
        if total.parse() == Ok(upload.data.len()) {
            let upload = state.uploads.remove(number).unwrap();
            let size = upload.data.len().to_string();
            let id = state.create(upload);
            return ResponseTemplate::new(200).set_body_json(json!({ "id": id, "size": size }));
        }
        let answer = ResponseTemplate::new(308);
        match upload.data.len() {
            0 => answer,
            length => answer.insert_header("range", format!("bytes=0-{}", length - 1)),
        }
    }

    fn person() -> Settings {
        [("client_id", "client"), ("client_secret", "client-secret"), ("refresh_token", "hunter2")]
            .map(|(id, value)| (id.to_owned(), Secret::from(value)))
            .into()
    }

    fn key_file() -> &'static str {
        static FILE: LazyLock<String> = LazyLock::new(|| {
            let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
            let der: Pkcs8V1Der<'_> = key.as_der().unwrap();
            let pem = format!(
                "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                BASE64_STANDARD.encode(der.as_ref())
            );
            json!({ "client_email": "a@b.iam.gserviceaccount.com", "private_key": pem }).to_string()
        });
        &FILE
    }

    fn company() -> Settings {
        [("service_account_key", key_file()), ("folder_id", "shared")]
            .map(|(id, value)| (id.to_owned(), Secret::from(value)))
            .into()
    }

    /// Asks the stand-in, sends small pieces and does not wait before it tries again.
    fn store(server: &MockServer, settings: Settings) -> Drive {
        let mut account = Account::new(settings).unwrap();
        account.api = Url::parse(&server.uri()).unwrap();
        account.tokens = account.api.join("/token").unwrap();
        account.chunk_size = CHUNK;
        account.piece_size = CHUNK as u64;
        account.pause = Duration::ZERO;
        Drive(Arc::new(account))
    }

    fn data(bytes: impl Into<Vec<u8>>) -> BoxRead {
        Box::pin(io::Cursor::new(bytes.into()))
    }

    fn large(size: usize) -> Vec<u8> {
        (0..size).map(|n| (n / 7) as u8).collect()
    }

    fn cut_off(size: usize) -> BoxRead {
        let broken = stream::iter([Err::<Bytes, _>(io::Error::other("cut off"))]);
        Box::pin(data(vec![7; size]).chain(StreamReader::new(broken)))
    }

    async fn read(store: &Drive, name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    #[tokio::test]
    async fn a_persons_drive_works() {
        let drive = StandIn::default();
        let server = drive.start().await;
        let store = store(&server, person());
        // Nothing was saved yet, so there is no folder.
        assert!(store.list().await.unwrap().is_empty());

        assert_eq!(store.put("shop/1.dump", data("old")).await.unwrap(), 3);
        assert_eq!(store.put("shop/1.dump", data("newer")).await.unwrap(), 5);
        assert_eq!(store.put("empty", data("")).await.unwrap(), 0);
        for size in [2 * CHUNK + 3, 2 * CHUNK] {
            assert_eq!(store.put("large", data(large(size))).await.unwrap(), size as u64);
            assert!(read(&store, "large").await == large(size), "{size}");
        }
        assert_eq!(read(&store, "shop/1.dump").await, b"newer");
        assert_eq!(read(&store, "empty").await, b"");
        assert_eq!(drive.names(), ["empty", "large", "shop/1.dump"]);

        let files = store.list().await.unwrap();
        let found: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.size)).collect();
        let size = 2 * CHUNK as u64;
        assert_eq!(found, [("empty", 0), ("large", size), ("shop/1.dump", 5)]);
        assert!(files[0].modified_ms > 1_767_225_600_000);

        // One folder, and one sign-in for it all.
        {
            let state = drive.state();
            assert_eq!(state.files.values().filter(|file| file.folder).count(), 1);
            assert_eq!(state.asked.iter().filter(|asked| *asked == "POST /token").count(), 1);
        }

        store.remove("large").await.unwrap();
        store.remove("large").await.unwrap();
        assert_eq!(drive.names(), ["empty", "shop/1.dump"]);
        assert_eq!(store.get("large").await.err().unwrap().code(), "not_found");
    }

    #[tokio::test]
    async fn a_break_in_the_middle_is_taken_up_again() {
        let drive = StandIn::default();
        let server = drive.start().await;
        let store = store(&server, person());
        for breaks in [1, 3] {
            drive.state().breaks = breaks;
            let size = 2 * CHUNK + 3;
            assert_eq!(store.put("1.dump", data(large(size))).await.unwrap(), size as u64);
            assert!(read(&store, "1.dump").await == large(size));
        }
    }

    #[tokio::test]
    async fn an_upload_that_fails_leaves_the_old_backup_and_nothing_half_done() {
        let drive = StandIn::default();
        let server = drive.start().await;
        let store = store(&server, person());
        store.put("1.dump", data("old")).await.unwrap();
        for size in [100, 2 * CHUNK] {
            let error = store.put("1.dump", cut_off(size)).await.unwrap_err();
            assert!(error.to_string().contains("cut off"), "{error}");
        }
        drive.state().breaks = 100;
        assert!(store.put("1.dump", data(large(CHUNK * 3))).await.is_err());
        assert_eq!(read(&store, "1.dump").await, b"old");
        assert_eq!(drive.names(), ["1.dump"]);
        assert!(drive.state().uploads.is_empty(), "the unfinished uploads were thrown away");
    }

    #[tokio::test]
    async fn a_shared_drive_works() {
        let drive = StandIn::default();
        let folder = File { folder: true, parent: "drive1".into(), ..File::default() };
        drive.add("shared", folder);
        // The account may manage the folder but not delete for good.
        drive.state().no_delete = true;
        let server = drive.start().await;
        let store = store(&server, company());
        store.put("1.dump", data("old")).await.unwrap();
        store.put("1.dump", data("new")).await.unwrap();
        assert_eq!(read(&store, "1.dump").await, b"new");
        assert_eq!(drive.names(), ["1.dump"]);
        store.remove("1.dump").await.unwrap();
        assert!(drive.names().is_empty(), "moved to the bin");
        assert!(store.list().await.unwrap().is_empty());

        // A folder that is gone must not look like a store without backups.
        drive.state().files.clear();
        for error in
            [store.put("1.dump", data("x")).await.unwrap_err(), store.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "folder_id"));
        }
        // A service account cannot keep files anywhere else.
        drive.add("shared2", File { folder: true, parent: "root".into(), ..File::default() });
        let mut settings = company();
        settings.insert("folder_id".into(), Secret::from("shared2"));
        let error = self::store(&server, settings).list().await.unwrap_err();
        assert!(error.public_message().contains("shared drive"), "{error}");
    }

    #[tokio::test]
    async fn a_refusal_is_explained_without_secrets() {
        let drive = StandIn::default();
        let server = drive.start().await;
        let mut wrong = person();
        wrong.insert("refresh_token".into(), Secret::from("hunter3"));
        let error = store(&server, wrong).list().await.unwrap_err();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "refresh_token"));
        assert!(error.public_message().contains("Google"), "{error}");
        assert!(!format!("{error:?}").contains("hunter3"));
    }

    #[tokio::test]
    async fn a_list_without_an_end_is_an_error() {
        let server = MockServer::start().await;
        let answer = |request: &Request| {
            let body = if request.url.path() == "/token" {
                json!({ "access_token": "access-1", "expires_in": 3599 })
            } else {
                json!({ "files": [], "nextPageToken": "more" })
            };
            ResponseTemplate::new(200).set_body_json(body)
        };
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = store(&server, person()).list().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[test]
    fn what_is_filled_in_is_checked() {
        let cases: [(Settings, &str, &str); 6] = [
            (person(), "client_secret", ""),
            (person(), "folder", "a'b"),
            (person(), "service_account_key", "{}"),
            (company(), "folder_id", "a' or 'b"),
            (company(), "service_account_key", "{\"private_key\":\"hunter2\"}"),
            (Settings::new(), "client_id", ""),
        ];
        for (mut settings, field, value) in cases {
            settings.insert(field.into(), Secret::from(value));
            let error = open::<dyn BackupStore>("google_drive", settings).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
        assert!(open::<dyn BackupStore>("google_drive", person()).is_ok());
        assert!(open::<dyn BackupStore>("google_drive", company()).is_ok());
    }
}
