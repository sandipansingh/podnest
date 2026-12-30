use std::{path::PathBuf, time::Duration};

use anyhow::{Context, anyhow};
use bollard::{
    Docker,
    models::{EndpointSettings, NetworkConnectRequest},
};
use http_body_util::{BodyExt, Full};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_core::{Error, OrInternal, Result};
use serde_json::Value;
use tokio::{net::UnixStream, time::timeout};

use super::{Site, Tls, config::config};
use crate::network::network_name;

/// Talks to Caddy's admin API, which only listens on a Unix socket.
#[derive(Clone, Debug)]
pub struct Caddy {
    socket: PathBuf,
    container: String,
}

impl Caddy {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket, container: "podnest-caddy".into() }
    }

    /// For a Caddy whose container has another name.
    pub fn with_container(self, name: impl Into<String>) -> Self {
        Self { container: name.into(), ..self }
    }

    pub(crate) fn container(&self) -> &str {
        &self.container
    }

    /// Makes these the only sites. If it fails, the sites from before stay as they were.
    pub async fn apply(&self, sites: &[Site], tls: &Tls) -> Result<()> {
        self.load(&config(sites, tls)?).await
    }

    /// Replaces Caddy's whole config. Use `apply`; this is public for its tests.
    #[doc(hidden)]
    pub async fn load(&self, config: &Value) -> Result<()> {
        let sent = timeout(Duration::from_secs(60), self.post_load(config.to_string())).await;
        sent.map_err(|_| anyhow!("no answer in 60 seconds"))
            .flatten()
            .with_context(|| format!("Caddy at {} did not take the routes", self.socket.display()))
            .internal()
    }

    async fn post_load(&self, config: String) -> anyhow::Result<()> {
        let stream = UnixStream::connect(&self.socket).await?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection);
        let request = Request::post("/load")
            .header("Host", "localhost")
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from(config)))?;
        let answer = sender.send_request(request).await?;
        let status = answer.status();
        if status != StatusCode::OK {
            let body = answer.into_body().collect().await?.to_bytes();
            return Err(anyhow!("{status}: {}", String::from_utf8_lossy(&body).trim()));
        }
        Ok(())
    }

    /// Lets Caddy reach the apps of an environment. Doing it again changes nothing.
    pub async fn join(&self, environment_id: &str) -> Result<()> {
        let docker = Docker::connect_with_local_defaults().internal()?;
        let network = network_name(environment_id);
        let request = NetworkConnectRequest {
            container: self.container.clone(),
            endpoint_config: Some(EndpointSettings {
                // Docker routes published ports through the network with the highest priority. If
                // that moved to a new network, open connections would break.
                gw_priority: Some(-1),
                ..Default::default()
            }),
        };
        let Err(error) = docker.connect_network(&network, request).await else { return Ok(()) };
        if self.is_in(&docker, &network).await? {
            return Ok(());
        }
        Err(match error {
            bollard::errors::Error::DockerResponseServerError { status_code: 404, .. } => {
                Error::not_found("network")
            }
            error => Error::Internal(anyhow!(error).context(format!("joining {network}"))),
        })
    }

    async fn is_in(&self, docker: &Docker, network: &str) -> Result<bool> {
        let caddy = docker
            .inspect_container(&self.container, None)
            .await
            .with_context(|| format!("looking at the container {}", self.container))
            .internal()?;
        let networks = caddy.network_settings.and_then(|settings| settings.networks);
        Ok(networks.is_some_and(|networks| networks.contains_key(network)))
    }
}
