//! Talks to `engine` over its Unix socket. `web` has no other way to reach Docker.

use std::{path::PathBuf, sync::Arc, time::Duration};

use futures_util::{Stream, StreamExt, stream};
use http_body_util::{BodyExt, BodyStream, Empty, Limited};
use hyper::{Method, Request, Response, body::Bytes, body::Incoming, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_actions::areas::{compose::PartNow, swarm::OnServer, system::OwnDomains};
use podnest_core::{Error, LogLine, OrInternal, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{net::UnixStream, time::timeout};
use utoipa::ToSchema;

const WAIT: Duration = Duration::from_secs(3);
/// The first connection to another server takes longer.
const WAIT_FOR_SERVER: Duration = Duration::from_secs(20);
/// Longer than engine gives slow DNS servers.
const WAIT_FOR_NAMES: Duration = Duration::from_secs(45);

/// Before the servers of a Docker Swarm, where one is asked for: all copies there are read as one.
pub const ON_SWARM: &str = "swarm:";

#[derive(Clone, Debug)]
pub struct EngineClient {
    socket: Arc<PathBuf>,
}

/// How `engine` is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EngineHealth {
    /// `ok`, `docker_unreachable`, `disk_full`, `database_unreachable`, or `unreachable` if `engine` does not answer.
    pub status: String,
    /// What is wrong, for people.
    pub message: Option<String>,
}

/// A name for Podnest itself, and whether it leads to this server.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct OwnName {
    /// Such as `deploy.example.com` or `*.apps.example.com`.
    pub name: String,
    /// The kind of DNS record it needs, `A` or `AAAA`. Empty if the server's address is not known.
    pub kind: Option<String>,
    /// What the record must say.
    pub value: Option<String>,
    pub ok: bool,
    /// What is wrong, for people.
    pub problem: Option<String>,
}

/// An address that visitors reach only through the Cloudflare Tunnel once it is on.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct TunnelAddress {
    /// Such as `shop.example.com` or `*.apps.example.com`.
    pub host: String,
    /// The IP addresses that its DNS record leads to now. Podnest does not change that record, so
    /// remove it when the tunnel is on. Empty if there is none.
    pub leads_to: Vec<String>,
    /// The DNS answered. If not, `leads_to` says nothing.
    pub known: bool,
}

impl EngineClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self { socket: Arc::new(socket.into()) }
    }

    /// Tells `engine` to look for jobs now. It never fails and never waits: `engine` also looks by
    /// itself every few seconds, so a job that is saved is never lost.
    pub fn wake(&self) {
        let client = self.clone();
        tokio::spawn(async move {
            if let Err(error) = client.send(Method::POST, "/wake").await {
                tracing::debug!("could not wake engine: {error}");
            }
        });
    }

    pub async fn health(&self) -> EngineHealth {
        let health = async {
            let answer = self.send(Method::GET, "/health").await?;
            read(answer).await
        };
        health.await.unwrap_or_else(|error: Error| {
            tracing::warn!("engine does not answer: {error}");
            EngineHealth {
                status: "unreachable".to_owned(),
                message: Some("The part of Podnest that runs apps does not answer.".to_owned()),
            }
        })
    }

    /// The log lines of a container from `since_ms` on, and new ones as they come. With a service,
    /// only if the container belongs to it.
    pub async fn logs(
        &self,
        server_id: &str,
        container: &str,
        service_id: Option<&str>,
        since_ms: i64,
    ) -> Result<impl Stream<Item = Result<LogLine>> + Send + use<>> {
        let query = format!("since_ms={since_ms}&follow=true");
        self.read_logs(server_id, container, service_id, query).await
    }

    /// The newest log lines of a container that are there now, oldest first.
    pub async fn last_logs(
        &self,
        server_id: &str,
        container: &str,
        service_id: Option<&str>,
        lines: u32,
    ) -> Result<impl Stream<Item = Result<LogLine>> + Send + use<>> {
        self.read_logs(server_id, container, service_id, format!("last={lines}")).await
    }

    /// What the containers of a Compose project do now.
    pub async fn compose(&self, server_id: &str, service_id: &str) -> Result<Vec<PartNow>> {
        let path = format!("/compose/{server_id}/{service_id}");
        let answer = self.send_and_wait(Method::GET, &path, WAIT_FOR_SERVER).await?;
        match answer.status().as_u16() {
            200 => read(answer).await,
            status => Err(anyhow::anyhow!("engine answered {status} for a project").into()),
        }
    }

    /// What the containers of a project do on each of its servers in a Docker Swarm.
    pub async fn swarm(&self, servers: &[String], service_id: &str) -> Result<Vec<OnServer>> {
        let path = format!("/swarm/{}/{service_id}", servers.join(","));
        let answer = self.send_and_wait(Method::GET, &path, WAIT_FOR_SERVER).await?;
        match answer.status().as_u16() {
            200 => read(answer).await,
            status => Err(anyhow::anyhow!("engine answered {status} for a Docker Swarm").into()),
        }
    }

    /// Whether new names for Podnest itself lead here. The dashboard's comes first.
    pub async fn own_names(&self, names: &OwnDomains) -> Result<Vec<OwnName>> {
        // Checked when they were read: letters, digits, dots and dashes only.
        let path = format!("/own-names?dashboard={}&apps={}", names.dashboard, names.apps);
        let gone = |_| Error::conflict("The part of Podnest that runs apps does not answer.");
        let answer = self.send_and_wait(Method::GET, &path, WAIT_FOR_NAMES).await.map_err(gone)?;
        match answer.status().as_u16() {
            200 => read(answer).await,
            409 => Err(refusal(answer).await?),
            status => Err(anyhow::anyhow!("engine answered {status} for its own names").into()),
        }
    }

    /// Where the addresses of this install lead now, before a Cloudflare Tunnel is switched on.
    pub async fn tunnel_addresses(&self) -> Result<Vec<TunnelAddress>> {
        let gone = |_| Error::conflict("The part of Podnest that runs apps does not answer.");
        let answer = self.send_and_wait(Method::GET, "/tunnel/addresses", WAIT_FOR_NAMES);
        let answer = answer.await.map_err(gone)?;
        match answer.status().as_u16() {
            200 => read(answer).await,
            409 => Err(refusal(answer).await?),
            status => Err(anyhow::anyhow!("engine answered {status} for the tunnel").into()),
        }
    }

    async fn read_logs(
        &self,
        server_id: &str,
        container: &str,
        service_id: Option<&str>,
        mut query: String,
    ) -> Result<impl Stream<Item = Result<LogLine>> + Send + use<>> {
        // They go into an address, so nothing else may be in them.
        let safe = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        // Several servers are those of a Docker Swarm.
        let (kind, mut servers) = match server_id.strip_prefix(ON_SWARM) {
            Some(servers) => ("swarm", servers.split(',')),
            None => ("servers", server_id.split(',')),
        };
        let is_one = kind == "swarm" || !server_id.contains(',');
        let names_are_safe = safe(container) && service_id.is_none_or(safe) && servers.all(safe);
        if !is_one || !names_are_safe {
            return Err(Error::not_found("container"));
        }
        if let Some(id) = service_id {
            query.push_str(&format!("&service_id={id}"));
        }
        let server_id = server_id.trim_start_matches(ON_SWARM);
        let path = format!("/{kind}/{server_id}/containers/{container}/logs?{query}");
        let answer = self.send_and_wait(Method::GET, &path, WAIT_FOR_SERVER).await?;
        match answer.status().as_u16() {
            200 => Ok(lines(answer.into_body())),
            404 => Err(Error::not_found("container")),
            // Such as a server that cannot be reached. The message is written for people.
            409 => Err(refusal(answer).await?),
            status => Err(anyhow::anyhow!("engine answered {status} for logs").into()),
        }
    }

    async fn send(&self, method: Method, path: &str) -> Result<Response<Incoming>> {
        self.send_and_wait(method, path, WAIT).await
    }

    async fn send_and_wait(
        &self,
        method: Method,
        path: &str,
        wait: Duration,
    ) -> Result<Response<Incoming>> {
        let answer = async {
            let stream = UnixStream::connect(&*self.socket).await?;
            let (mut sender, connection) =
                http1::handshake(TokioIo::new(stream)).await.internal()?;
            // Ends by itself as soon as the answer has been read or dropped.
            tokio::spawn(connection);
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "engine")
                .body(Empty::<Bytes>::new())
                .internal()?;
            sender.send_request(request).await.internal()
        };
        timeout(wait, answer).await.internal()?
    }
}

/// The message is written for people.
async fn refusal(answer: Response<Incoming>) -> Result<Error> {
    let refusal: serde_json::Value = read(answer).await?;
    Ok(Error::conflict(refusal["error"]["message"].as_str().unwrap_or_default()))
}

async fn read<T: DeserializeOwned>(answer: Response<Incoming>) -> Result<T> {
    let body = Limited::new(answer.into_body(), 64 * 1024).collect();
    let body = timeout(WAIT, body).await.internal()?;
    let body = body.map_err(|error| anyhow::anyhow!(error))?.to_bytes();
    serde_json::from_slice(&body).internal()
}

/// Every line of the body is one `LogLine` as JSON.
fn lines(body: Incoming) -> impl Stream<Item = Result<LogLine>> + Send {
    let state = (BodyStream::new(body), Vec::<u8>::new());
    stream::unfold(state, |(mut body, mut waiting)| async move {
        loop {
            if let Some(end) = waiting.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = waiting.drain(..=end).collect();
                return Some((serde_json::from_slice(&line).internal(), (body, waiting)));
            }
            match body.next().await? {
                Ok(frame) => waiting.extend(frame.into_data().unwrap_or_default()),
                Err(_) => return None,
            }
        }
    })
}
