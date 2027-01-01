//! Talks to Podnest's API.

use std::{net::IpAddr, time::Duration};

use podnest_core::{Error, OrInternal, Result, Secret};
use reqwest::{Client, Method, Response, StatusCode, Url, header::CONTENT_TYPE, redirect::Policy};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use crate::text::fence;

const MOST_BYTES: usize = 4 << 20;
/// How long live lines are collected, and how long to wait for another one.
const LIVE: Duration = Duration::from_secs(5);
const LIVE_PAUSE: Duration = Duration::from_secs(1);

pub struct Api {
    client: Client,
    base: String,
    key: Secret,
    /// Who asks, if it is not this program itself.
    from: Option<IpAddr>,
}

impl Api {
    pub fn new(url: &str, key: Secret, from: Option<IpAddr>) -> Result<Self> {
        let url = Url::parse(url.trim()).ok().filter(is_safe).ok_or_else(|| {
            Error::invalid(
                "url",
                "The address must start with https://, so that nobody on the way can read the key. \
                 http:// works only for this computer. It must not hold a name or password.",
            )
        })?;
        let builder = Client::builder();
        // A proxy reads what goes over http://, and that includes the key.
        let builder = if url.scheme() == "http" { builder.no_proxy() } else { builder };
        let client = builder
            .user_agent(concat!("podnest-mcp/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            // Following one could hand the key to somebody else.
            .redirect(Policy::none())
            .build()
            .internal()?;
        let place = url.path().trim_end_matches('/');
        let base = format!("{}{place}/api/v1", url.origin().ascii_serialization());
        Ok(Self { client, base, key, from })
    }

    /// Makes sure that the key is one for an AI, and returns the ID of its team.
    ///
    /// With any other key, the server could not tell an AI that calls the API directly from a
    /// script of the owner, and would not ask for approval.
    pub async fn check_key(&self) -> Result<String> {
        let reply = self.send("GET", "/api-keys/current", &[], &Value::Null).await;
        let key = reply.map_err(|_| {
            Error::conflict(
                "Podnest did not accept this key, or cannot be reached. Check the address, and \
                 that the key was made for an AI and has not expired.",
            )
        })?;
        if key.body["for_ai"] != true {
            return Err(Error::conflict(
                "This key was not made for an AI, so its changes would not wait for your \
                 approval. Make a new key for an AI in the dashboard, and use that one.",
            ));
        }
        let team_id = key.body["team_id"].as_str().unwrap_or_default();
        // It becomes part of what the AI is told, so it must be nothing but an ID.
        let is_id = team_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        Ok(if is_id { team_id.to_owned() } else { String::new() })
    }

    pub async fn description(&self) -> Result<Value> {
        let reply = self.send("GET", "/openapi.json", &[], &Value::Null).await;
        reply
            .map(|reply| reply.body)
            .map_err(|_| Error::conflict("Podnest did not say what it can do. Is it up to date?"))
    }

    /// An answer other than 2xx is an error, already in the words for the AI.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: &Value,
    ) -> Result<Reply, String> {
        let unreachable = |_| "Podnest cannot be reached right now.".to_owned();
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| "Wrong method.")?;
        let changes = method != Method::GET;
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(self.key.expose())
            .header("x-podnest-client", "mcp")
            .query(query);
        if let Some(from) = self.from {
            request = request.header("x-forwarded-for", from.to_string());
        }
        if !body.is_null() {
            request = request.json(body);
        }
        let answer = request.send().await.map_err(|error| {
            if changes && !error.is_connect() {
                "Podnest did not answer. The change may have been made, so look before you try \
                 again."
                    .to_owned()
            } else {
                unreachable(error)
            }
        })?;
        let status = answer.status();
        let kind = answer.headers().get(CONTENT_TYPE).and_then(|kind| kind.to_str().ok());
        let body = if kind.is_some_and(|kind| kind.starts_with("text/event-stream")) {
            live(answer).await
        } else {
            let text = whole(answer).await?;
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        if status.is_success() {
            Ok(Reply { status, body })
        } else {
            Err(fence(&format!("Podnest answered with an error ({}).", status.as_u16()), body))
        }
    }
}

fn is_safe(url: &Url) -> bool {
    let here = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let private = url.scheme() == "https" || url.scheme() == "http" && here;
    private && url.username().is_empty() && url.password().is_none()
}

async fn whole(mut answer: Response) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|_| "The answer broke off.")? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MOST_BYTES {
            return Err("The answer is too long. Ask for less at once.".into());
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Collects server-sent events for a moment, because the logs of a running app never end.
async fn live(mut answer: Response) -> Value {
    let end = Instant::now() + LIVE;
    let mut pause = end;
    let mut bytes = Vec::new();
    let mut begun = false;
    while let Ok(Ok(Some(chunk))) = timeout_at(pause.min(end), answer.chunk()).await {
        bytes.extend_from_slice(&chunk);
        // The server says hello with a comment, long before a slow log has its first line.
        begun = begun || bytes.starts_with(b"data:") || bytes.windows(6).any(|at| at == b"\ndata:");
        // Only the newest lines count.
        let extra = bytes.len().saturating_sub(MOST_BYTES);
        bytes.drain(..extra);
        if begun {
            pause = Instant::now() + LIVE_PAUSE;
        }
    }
    events(&String::from_utf8_lossy(&bytes))
}

/// The data of each complete event.
fn events(text: &str) -> Value {
    let text = text.replace("\r\n", "\n");
    let Some((complete, _)) = text.rsplit_once("\n\n") else { return json!([]) };
    let data = |event: &str| {
        let lines: Vec<_> = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect();
        let data = lines.join("\n");
        (!lines.is_empty()).then(|| serde_json::from_str(&data).unwrap_or(Value::String(data)))
    };
    complete.split("\n\n").filter_map(data).collect()
}

pub struct Reply {
    status: StatusCode,
    pub body: Value,
}

impl Reply {
    /// Whether a person has to approve the change first.
    pub fn waits(&self) -> bool {
        self.status == StatusCode::ACCEPTED
    }

    pub fn is_preview(&self) -> bool {
        self.body.get("change").is_some() && self.body["plan_id"].is_null()
    }

    pub fn told(self, said: &str) -> String {
        fence(said, self.body)
    }
}
