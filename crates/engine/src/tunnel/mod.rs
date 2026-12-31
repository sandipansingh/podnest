//! Cloudflare Tunnel, for servers that visitors cannot reach directly.
//!
//! Cloudflare's program `cloudflared` opens a connection from this server to Cloudflare, and
//! visitors come in through it. It runs only while the tunnel is switched on, in a network it
//! shares with nobody but Caddy. Caddy needs `Tunnel::tls` for its sites then.

pub mod addresses;
mod cloudflare;
mod follow;
mod start;

use std::{collections::HashMap, net::Ipv4Addr, sync::Arc, time::Duration};

use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{
        ContainerCreateBody, ContainerInspectResponse, EndpointIpamConfig, EndpointSettings,
        HostConfig, HostConfigLogConfig, Ipam, IpamConfig, NetworkCreateRequest,
        NetworkDisconnectRequest, NetworkingConfig, RestartPolicy, RestartPolicyNameEnum,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions,
        InspectNetworkOptions,
    },
};
use futures_util::TryStreamExt;
use podnest_actions::areas::tunnel::{TunnelState, find_token};
use podnest_core::{Error, OrInternal, Result, Secret};

pub use cloudflare::{Cloudflare, NewTunnel, Pointed};
pub use follow::Follower;

use crate::{
    host::{Host, MANAGED},
    network::network_name,
    routes::{Caddy, Tls},
};

/// Newer versions come with new versions of Podnest.
pub const IMAGE: &str = "cloudflare/cloudflared:2026.12.2";

/// It usually needs about 30 MB. The rest is for large uploads and many visitors at once.
const MOST_MEMORY: i64 = 256 * 1024 * 1024;
/// Only reachable inside its own container. It tells whether there is a connection.
const STATUS_ADDRESS: &str = "127.0.0.1:20241";
/// Visitors may finish their requests before it stops.
const GRACE: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Tunnel {
    host: Arc<dyn Host>,
    caddy: Caddy,
    /// The container and the network are both called `podnest-<id>`.
    id: String,
    /// The third number of its addresses, `10.210.<subnet>.0/29`. Environments use 10.211.
    subnet: u8,
    image: String,
}

impl Tunnel {
    pub fn new(host: Arc<dyn Host>, caddy: Caddy) -> Self {
        Self { host, caddy, id: "tunnel".into(), subnet: 0, image: IMAGE.into() }
    }

    /// Several of them side by side, with a changed program. Only for tests.
    #[doc(hidden)]
    pub fn stand_in(self, id: &str, subnet: u8, image: &str) -> Self {
        Self { id: id.into(), subnet, image: image.into(), ..self }
    }

    /// What Caddy needs to know while the tunnel is on, for `Caddy::apply`.
    pub fn tls(&self) -> Tls {
        Tls::Tunnel { from: self.address(6) }
    }

    /// Where the tunnel sends all visitors.
    fn origin(&self) -> String {
        format!("http://{}:80", self.caddy.container())
    }

    /// Makes sure the tunnel runs with this token, and that it reaches Caddy. Doing it again
    /// repairs what is missing, and leaves a tunnel alone that is as it should be.
    pub async fn switch_on(&self, token: &Secret) -> Result<()> {
        let token = find_token(token)?;
        let docker = Docker::connect_with_local_defaults().internal()?;
        self.ensure_image(&docker).await?;
        self.ensure_network(&docker).await?;
        self.caddy.join(&self.id).await?;

        let name = self.name();
        let wanted = format!("TUNNEL_TOKEN={}", token.expose());
        match docker.inspect_container(&name, None).await {
            Ok(found) if self.is_current(&found, &wanted) => {
                // Docker says nothing if it already runs.
                return docker.start_container(&name, None).await.map(drop).map_err(failed);
            }
            Ok(_) => self.host.remove(&name).await?,
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(failed(error)),
        }
        let options = CreateContainerOptionsBuilder::default().name(&name).build();
        docker.create_container(Some(options), self.container(wanted)).await.map_err(failed)?;
        docker.start_container(&name, None).await.map(drop).map_err(failed)
    }

    /// Removes the program and its network. Nothing of the tunnel stays in memory.
    pub async fn switch_off(&self) -> Result<()> {
        let name = self.name();
        match self.host.stop(&name, GRACE).await {
            Err(Error::NotFound { .. }) => {}
            result => result?,
        }
        self.host.remove(&name).await?;

        let docker = Docker::connect_with_local_defaults().internal()?;
        let network = match docker.inspect_network(&name, None::<InspectNetworkOptions>).await {
            Ok(network) => network,
            Err(error) if is_missing(&error) => return Ok(()),
            Err(error) => return Err(failed(error)),
        };
        // Caddy is still in it.
        for container in network.containers.unwrap_or_default().into_keys() {
            let leave = NetworkDisconnectRequest { container, force: Some(true) };
            docker.disconnect_network(&name, leave).await.map_err(failed)?;
        }
        docker.remove_network(&name).await.map_err(failed)
    }

    pub async fn state(&self) -> Result<TunnelState> {
        let name = self.name();
        match self.host.state(&name).await? {
            None => return Ok(TunnelState::Off),
            Some(state) if !state.running => return Ok(TunnelState::Connecting),
            Some(_) => {}
        }
        let ask = ["cloudflared", "tunnel", "--metrics", STATUS_ADDRESS, "ready"];
        match self.host.exec(&name, &ask.map(str::to_owned)).await {
            Ok(answer) if answer.exit_code == 0 => Ok(TunnelState::Connected),
            // It stopped in between.
            Ok(_) | Err(Error::NotFound { .. } | Error::Conflict { .. }) => {
                Ok(TunnelState::Connecting)
            }
            Err(error) => Err(error),
        }
    }

    fn name(&self) -> String {
        network_name(&self.id)
    }

    fn address(&self, last: u8) -> Ipv4Addr {
        Ipv4Addr::new(10, 210, self.subnet, last)
    }

    async fn ensure_image(&self, docker: &Docker) -> Result<()> {
        match docker.inspect_image(&self.image, None::<InspectImageOptions>).await {
            Ok(_) => return Ok(()),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(failed(error)),
        }
        let options = CreateImageOptionsBuilder::default().from_image(&self.image).build();
        let loaded: std::result::Result<Vec<_>, _> =
            docker.create_image(Some(options), None, None).try_collect().await;
        loaded.map(drop).map_err(|error| {
            tracing::warn!("{} could not be downloaded: {error}", self.image);
            Error::conflict(
                "The tunnel's program could not be downloaded from Docker Hub. Check this \
                 server's connection to the internet and try again.",
            )
        })
    }

    async fn ensure_network(&self, docker: &Docker) -> Result<()> {
        let name = self.name();
        match docker.inspect_network(&name, None::<InspectNetworkOptions>).await {
            Ok(_) => return Ok(()),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(failed(error)),
        }
        let range = IpamConfig {
            subnet: Some(format!("{}/29", self.address(0))),
            gateway: Some(self.address(1).to_string()),
            // Docker gives addresses only from this part to others. So the one that Caddy
            // believes, which is outside of it, always belongs to the tunnel.
            ip_range: Some(format!("{}/30", self.address(0))),
            ..Default::default()
        };
        let network = NetworkCreateRequest {
            name,
            driver: Some("bridge".into()),
            ipam: Some(Ipam { config: Some(vec![range]), ..Default::default() }),
            labels: Some(labels()),
            ..Default::default()
        };
        docker.create_network(network).await.map(drop).map_err(|error| {
            if error.to_string().contains("overlaps") {
                return Error::conflict(format!(
                    "The tunnel needs the address range {}/29, which is already used on this \
                     server.",
                    self.address(0)
                ));
            }
            failed(error)
        })
    }

    fn is_current(&self, found: &ContainerInspectResponse, token: &str) -> bool {
        let Some(config) = &found.config else { return false };
        config.image.as_ref() == Some(&self.image)
            && config.env.iter().flatten().any(|variable| variable == token)
    }

    fn container(&self, token: String) -> ContainerCreateBody {
        let name = self.name();
        let grace = format!("{}s", GRACE.as_secs());
        let command = [
            "tunnel",
            "--no-autoupdate",
            "--metrics",
            STATUS_ADDRESS,
            "--grace-period",
            &grace,
            "run",
        ];
        let endpoint = EndpointSettings {
            ipam_config: Some(EndpointIpamConfig {
                ipv4_address: Some(self.address(6).to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        ContainerCreateBody {
            image: Some(self.image.clone()),
            // Not an argument, because everybody on the server can see those.
            env: Some(vec![token]),
            cmd: Some(command.map(str::to_owned).to_vec()),
            labels: Some(labels()),
            host_config: Some(HostConfig {
                network_mode: Some(name.clone()),
                memory: Some(MOST_MEMORY),
                pids_limit: Some(256),
                privileged: Some(false),
                readonly_rootfs: Some(true),
                cap_drop: Some(vec!["ALL".into()]),
                security_opt: Some(vec!["no-new-privileges".into()]),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    ..Default::default()
                }),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("json-file".into()),
                    config: Some(HashMap::from([
                        ("max-size".into(), "10m".into()),
                        ("max-file".into(), "3".into()),
                    ])),
                }),
                ..Default::default()
            }),
            networking_config: Some(NetworkingConfig {
                endpoints_config: Some(HashMap::from([(name, endpoint)])),
            }),
            ..Default::default()
        }
    }
}

fn labels() -> HashMap<String, String> {
    HashMap::from([(MANAGED.to_owned(), "true".to_owned())])
}

fn is_missing(error: &DockerError) -> bool {
    matches!(error, DockerError::DockerResponseServerError { status_code: 404, .. })
}

fn failed(error: DockerError) -> Error {
    Error::Internal(anyhow::Error::new(error).context("the tunnel"))
}
