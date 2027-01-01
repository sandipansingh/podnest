//! Podnest's public API, as far as this program uses it.

use std::{fmt, time::Duration};

use anyhow::{Context, Result, bail};
use reqwest::{Method, RequestBuilder, Response, StatusCode, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::Role,
    },
};

use crate::{config::Login, events::Events};

pub type Tunnel = WebSocketStream<reqwest::Upgraded>;

pub struct Client {
    http: reqwest::Client,
    login: Login,
}

/// An answer that says no.
#[derive(Debug)]
pub struct Refused {
    pub status: StatusCode,
    pub code: String,
    message: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &*self.code {
            "not_built_yet" => write!(f, "This is planned, but not built yet on this server."),
            "signed_out" => write!(
                f,
                "The API key is wrong or no longer valid. Make one in the dashboard and run \
                 podnest login."
            ),
            _ => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for Refused {}

/// Nothing was done yet, because a person has to approve it first.
#[derive(Debug)]
pub struct Waiting {
    pub plan_id: String,
}

impl fmt::Display for Waiting {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Nothing was changed yet. A person has to approve plan {} in the dashboard first.",
            self.plan_id
        )
    }
}

impl std::error::Error for Waiting {}

pub fn has_code(error: &anyhow::Error, code: &str) -> bool {
    error.downcast_ref::<Refused>().is_some_and(|refused| refused.code == code)
}

/// The answer to a change.
#[derive(Deserialize)]
pub struct Changed {
    #[serde(default)]
    pub id: String,
    pub audit_event_id: String,
}

#[derive(Deserialize)]
pub struct Page<T> {
    items: Vec<T>,
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct Named {
    pub id: String,
    pub name: String,
    pub slug: Option<String>,
}

#[derive(Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Deserialize)]
pub struct Service {
    pub id: String,
    pub environment_id: String,
    pub kind: String,
    pub name: String,
    pub slug: String,
    pub url: Option<String>,
    #[serde(default)]
    pub settings: Value,
    pub source: Option<Source>,
    pub auto_deploy_paused_at: Option<i64>,
    /// A person stopped it.
    #[serde(default)]
    pub stopped: bool,
}

#[derive(Deserialize)]
pub struct Source {
    pub kind: String,
    pub repo: Option<String>,
}

#[derive(Deserialize)]
pub struct EnvVar {
    pub id: String,
    pub name: String,
    pub value: Option<String>,
    pub secret: bool,
    pub scope_type: String,
    /// It comes from a database that a person connected.
    pub database: Option<FromDatabase>,
}

#[derive(Clone, Deserialize)]
pub struct FromDatabase {
    pub database_id: String,
    /// Such as `url`, `host` or `password`.
    pub part: String,
}

#[derive(Deserialize)]
pub struct Deploy {
    pub id: String,
    pub number: i64,
    pub state: String,
    pub live: bool,
    pub reason: Option<String>,
    pub commit_message: Option<String>,
}

#[derive(Deserialize)]
pub struct Connection {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub database_name: Option<String>,
    /// With the word PASSWORD in place of the password. Some kinds leave that out.
    #[serde(default)]
    pub url_without_password: String,
    /// Such as SQLite. `host` is empty then.
    #[serde(default)]
    pub is_file: bool,
    #[serde(default)]
    pub folders: Vec<DatabaseFolder>,
}

/// An app that has the folder of a database that is a file.
#[derive(Deserialize)]
pub struct DatabaseFolder {
    pub service_id: String,
    /// As the app sees it.
    pub file: String,
}

#[derive(Deserialize)]
struct LogLine {
    text: String,
}

/// Something typed by a person, made safe as one part of an address.
pub fn part(text: &str) -> String {
    let mut url = reqwest::Url::parse("http://x").expect("a valid address");
    url.path_segments_mut().expect("has a path").push(text);
    url.path().trim_start_matches('/').to_owned()
}

impl Client {
    pub fn new(login: Login) -> Result<Self> {
        let mut http = reqwest::Client::builder()
            .user_agent(concat!("podnest-cli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            // The key goes to the server that was chosen, and nowhere else.
            .redirect(reqwest::redirect::Policy::none())
            // A tunnel starts as a request of HTTP/1.
            .http1_only();
        if login.url.starts_with("http://") {
            // A proxy could read the key. With https:// it sees only where the connection goes.
            http = http.no_proxy();
        }
        Ok(Self { http: http.build()?, login })
    }

    pub fn url(&self) -> &str {
        &self.login.url
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let url = format!("{}/api/v1{path}", self.login.url);
        self.http.request(method, url).bearer_auth(&self.login.key)
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let answer = request.send().await.map_err(|error| {
            anyhow::anyhow!("{} does not answer: {}", self.login.url, root_cause(&error))
        })?;
        let status = answer.status();
        if status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS {
            return Ok(answer);
        }
        if status.is_redirection() {
            let to = answer.headers().get(header::LOCATION);
            let to = to.and_then(|to| to.to_str().ok()).unwrap_or("another address");
            bail!("{} sends visitors on to {to}. Sign in with that address.", self.login.url);
        }
        #[derive(Deserialize)]
        struct Body {
            error: Error,
        }
        #[derive(Deserialize)]
        struct Error {
            code: String,
            message: String,
        }
        match answer.json::<Body>().await {
            Ok(Body { error: Error { code, message } }) => {
                Err(Refused { status, code, message }.into())
            }
            Err(_) => {
                let message =
                    format!("{} answered {status}, but not as Podnest would.", self.login.url);
                Err(Refused { status, code: String::new(), message }.into())
            }
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let request = self.request(Method::GET, path).timeout(Duration::from_secs(60));
        self.send(request).await?.json().await.with_context(|| self.odd_answer(path))
    }

    fn odd_answer(&self, path: &str) -> String {
        format!("The answer of {} to {path} could not be read", self.login.url)
    }

    /// Reads a list to its end.
    pub async fn list<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let page = self.page(path, query, 100, after.as_deref()).await?;
            all.extend(page.items);
            match page.next {
                Some(next) if after.as_ref() != Some(&next) => after = Some(next),
                _ => return Ok(all),
            }
        }
    }

    /// Only the first items of a list.
    pub async fn first<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        limit: u8,
    ) -> Result<Vec<T>> {
        Ok(self.page(path, query, limit, None).await?.items)
    }

    async fn page<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        limit: u8,
        after: Option<&str>,
    ) -> Result<Page<T>> {
        let mut request = self.request(Method::GET, path).timeout(Duration::from_secs(60));
        request = request.query(query).query(&[("limit", limit)]);
        if let Some(after) = after {
            request = request.query(&[("after", after)]);
        }
        self.send(request).await?.json().await.with_context(|| self.odd_answer(path))
    }

    pub async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Changed> {
        let mut request = self.request(method, path).timeout(Duration::from_secs(60));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let answer = self.send(request).await?;
        self.changed(answer, path).await
    }

    pub async fn post(&self, path: &str, body: Option<Value>) -> Result<Changed> {
        self.change(Method::POST, path, body).await
    }

    /// Sends a gzipped tar, and gets the ID of the new deploy.
    pub async fn upload(&self, service_id: &str, file: tokio::fs::File) -> Result<Changed> {
        let path = format!("/services/{service_id}/upload");
        let size = file.metadata().await?.len();
        let request = self
            .request(Method::POST, &path)
            .header(header::CONTENT_TYPE, "application/gzip")
            .header(header::CONTENT_LENGTH, size)
            .body(file);
        let answer = self.send(request).await?;
        self.changed(answer, &path).await
    }

    async fn changed(&self, answer: Response, path: &str) -> Result<Changed> {
        if answer.status() == StatusCode::ACCEPTED {
            #[derive(Deserialize)]
            struct NotDone {
                plan_id: Option<String>,
            }
            let NotDone { plan_id } = answer.json().await.with_context(|| self.odd_answer(path))?;
            return Err(Waiting { plan_id: plan_id.unwrap_or_default() }.into());
        }
        answer.json().await.with_context(|| self.odd_answer(path))
    }

    /// Any request, for `podnest api`. Gives back the answer as it came.
    pub async fn raw(&self, method: Method, path: &str, body: Option<Value>) -> Result<String> {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request.json(&body);
        }
        Ok(self.send(request).await?.text().await?)
    }

    pub async fn logs(&self, path: &str) -> Result<Logs> {
        let request = self.request(Method::GET, path).header(header::ACCEPT, "text/event-stream");
        Ok(Logs { answer: self.send(request).await?, events: Events::default() })
    }

    /// A private connection to a database: one for each connection of the app.
    pub async fn tunnel(&self, database_id: &str) -> Result<Tunnel> {
        let key = generate_key();
        let request = self
            .request(Method::GET, &format!("/databases/{database_id}/tunnel"))
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, &key);
        let answer = self.send(request).await?;
        let accept = answer.headers().get(header::SEC_WEBSOCKET_ACCEPT);
        if answer.status() != StatusCode::SWITCHING_PROTOCOLS
            || accept.is_none_or(|accept| *accept != *derive_accept_key(key.as_bytes()))
        {
            bail!("The server, or a proxy in front of it, does not let WebSockets through.");
        }
        let stream = answer.upgrade().await?;
        Ok(WebSocketStream::from_raw_socket(stream, Role::Client, None).await)
    }
}

/// Log lines as they come.
pub struct Logs {
    answer: Response,
    events: Events,
}

impl Logs {
    /// `None` when the log is over. Can be dropped while it waits without losing a line.
    pub async fn next(&mut self) -> Option<String> {
        loop {
            while let Some(event) = self.events.next() {
                if let Ok(line) = serde_json::from_str::<LogLine>(&event) {
                    return Some(line.text);
                }
            }
            let bytes = self.answer.chunk().await.ok()??;
            self.events.add(&bytes);
        }
    }
}

/// The last and most exact reason, such as "Connection refused".
fn root_cause(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "it took too long".to_owned();
    }
    let mut error: &dyn std::error::Error = error;
    while let Some(source) = error.source() {
        error = source;
    }
    error.to_string()
}
