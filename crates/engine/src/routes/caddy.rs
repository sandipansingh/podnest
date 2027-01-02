use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker,
    models::{EndpointSettings, NetworkConnectRequest, NetworkDisconnectRequest},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_actions::areas::{
    fronts,
    spread::{Key, NAME},
};
use podnest_core::{Error, OrInternal, Result};
use serde_json::Value;
use tokio::{
    net::UnixStream,
    sync::Mutex,
    time::{sleep, timeout},
};

use super::{
    Certificate, Cloudflare, Site, SiteTarget, Tls,
    config::{self, Places, WEB, config},
    handover::{Second, prefer_the_newest, valid_for},
    proxies, targets,
};
use crate::{
    network::network_name,
    site_rules::asks_for_address,
    spread::{Shares, front::UNKNOWN},
};

/// Talks to Caddy's admin API, which only listens on a Unix socket.
#[derive(Clone, Debug)]
pub struct Caddy {
    socket: PathBuf,
    container: String,
    /// Held while the sites change, so that two changes at once do not mix.
    changing: Arc<Mutex<()>>,
    /// For which start of Caddy and which ports its newest servers are preferred.
    prefers: Arc<Mutex<Option<String>>>,
    /// Empty means the Docker of this server.
    docker: Option<PathBuf>,
    /// What it answers to the check whether a name leads here.
    here: String,
    /// Where the login gate asks. Empty means `web` itself.
    web: Option<String>,
    cloudflare: Option<Cloudflare>,
    proxies: Vec<String>,
    /// The apps that run on several servers.
    shares: Shares,
    plain: HashSet<String>,
    grpc: HashMap<String, u16>,
    copies: HashSet<String>,
    front: Option<Key>,
    http3: bool,
}

/// Long enough for the next request on every busy connection.
const CLOSING_TIME: Duration = Duration::from_secs(1);

/// In seconds.
const DOCKER_TIMEOUT: Duration = Duration::from_secs(60);

/// Its whole config can hold thousands of sites.
const LARGEST_ANSWER: usize = 64 * 1024 * 1024;
/// For small questions that are asked every minute, also on servers of others.
const MOST_SAID: usize = 1024 * 1024;
const SHORT: Duration = Duration::from_secs(10);

/// What Caddy says about one address that it passes requests on to.
#[derive(serde::Deserialize)]
struct Upstream {
    address: String,
    num_requests: u64,
}

impl Caddy {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            container: "podnest-caddy".into(),
            changing: Arc::default(),
            prefers: Arc::default(),
            docker: None,
            here: String::new(),
            web: None,
            cloudflare: None,
            proxies: Vec::new(),
            shares: Shares::default(),
            plain: HashSet::new(),
            grpc: HashMap::new(),
            copies: HashSet::new(),
            front: None,
            http3: std::env::var("PODNEST_HTTP3").is_ok_and(|value| value == "on"),
        }
    }

    /// For a Caddy whose container has another name.
    pub fn with_container(self, name: impl Into<String>) -> Self {
        Self { container: name.into(), ..self }
    }

    pub(crate) fn with_here(self, here: impl Into<String>) -> Self {
        Self { here: here.into(), ..self }
    }

    pub(crate) fn here(&self) -> &str {
        &self.here
    }

    pub(crate) fn container(&self) -> &str {
        &self.container
    }

    /// For a Caddy that runs in another Docker, such as the one of a second server.
    pub fn with_docker(self, socket: PathBuf) -> Self {
        Self { docker: Some(socket), ..self }
    }

    /// For a Caddy that cannot reach `web` by its name. `dial` is what Caddy connects to.
    pub fn with_web(self, dial: String) -> Self {
        Self { web: Some(dial), ..self }
    }

    /// Believes what comes from these networks about the visitors of these names. Each name must
    /// lead to Cloudflare and nowhere else, or others can make up an address there.
    #[must_use]
    pub fn with_cloudflare(self, from: Vec<String>, hosts: Vec<String>) -> Self {
        let cloudflare = (!hosts.is_empty()).then_some(Cloudflare { from, hosts });
        Self { cloudflare, ..self }
    }

    /// Believes these addresses and ranges about every visitor, and that one came with HTTPS. They
    /// are the owner's own web server or CDN in front of this server. Docker's networks that Caddy is
    /// in do not count, also if a range holds them.
    #[must_use]
    pub fn with_proxies(self, proxies: Vec<String>) -> Self {
        Self { proxies, ..self }
    }

    /// For a server with apps that run on several servers.
    #[must_use]
    pub fn with_shares(self, shares: Shares) -> Self {
        Self { shares, ..self }
    }

    /// The names that also answer without HTTPS, because a person wants it.
    pub fn with_plain(self, plain: HashSet<String>) -> Self {
        Self { plain, ..self }
    }

    /// The containers of apps that speak HTTP/2 without TLS, as gRPC servers do, and at which port.
    pub fn with_grpc(self, grpc: HashMap<String, u16>) -> Self {
        Self { grpc, ..self }
    }

    /// The names that several containers have together.
    pub fn with_copies(self, copies: HashSet<String>) -> Self {
        Self { copies, ..self }
    }

    /// For a server whose visitors come through another one. `key` is what the two know each other by.
    #[must_use]
    pub fn with_front(self, key: Option<Key>) -> Self {
        Self { front: key, ..self }
    }

    /// Only for a server that UDP reaches at port 443. Most firewalls of providers let just TCP
    /// through, so it is off unless `PODNEST_HTTP3` is `on`.
    #[must_use]
    pub fn with_http3(self, http3: bool) -> Self {
        Self { http3, ..self }
    }

    /// Makes these the only sites. If it fails, the sites from before stay as they were.
    ///
    /// Sending a site to another container touches no connection. Any other change, such as a new
    /// site or header, replaces Caddy's config, see `handover.rs`. Downloads, uploads and WebSockets
    /// go on. The first change after an update from a version without that closes the busy
    /// connections before it, each together with an answer, and can lose a visit that starts then.
    pub async fn apply(&self, sites: &[Site], tls: &Tls) -> Result<()> {
        self.apply_with(sites, tls, Vec::new()).await.map(|_| ())
    }

    /// The same with certificates that Caddy does not get itself. One that Caddy refuses is left out, so that
    /// it does not hold up every change of every app. Returns the IDs of those.
    pub async fn apply_with(
        &self,
        sites: &[Site],
        tls: &Tls,
        mut certificates: Vec<Certificate>,
    ) -> Result<Vec<String>> {
        let docker = self.docker()?;
        let ask = sites.iter().any(|site| {
            asks_for_address(&site.rules) || matches!(site.to, SiteTarget::Elsewhere(_))
        });
        let mut unknown = if ask { self.gateways(&docker).await? } else { Vec::new() };
        if ask && self.front.is_some() {
            unknown.push(UNKNOWN.to_owned());
        }
        let proxies = if self.proxies.is_empty() {
            Vec::new()
        } else {
            proxies::outside(&self.proxies, &self.networks(&docker).await?)
        };
        let new = |certificates: &[Certificate]| {
            let places = Places {
                web: self.web.as_deref().unwrap_or(WEB),
                here: &self.here,
                unknown: &unknown,
                cloudflare: self.cloudflare.as_ref(),
                proxies: &proxies,
                certificates,
                shares: &self.shares,
                plain: &self.plain,
                grpc: &self.grpc,
                copies: &self.copies,
                front: self.front.as_ref(),
                http3: self.http3,
            };
            config(sites, tls, &places)
        };
        // Servers with copies know each other by this name, so nobody else may bring one for it.
        let mut left_out: Vec<String> = certificates
            .extract_if(.., |own| own.facts.covers(NAME) || own.facts.covers(fronts::NAME))
            .map(|own| own.id)
            .collect();
        let mut config = new(&certificates)?;
        let targets = config::targets(sites);
        let sleepers = targets::Sleepers::of(sites);
        let _changing = self.changing.lock().await;
        // The new config needs its files. The ones in use change last, when nothing can fail.
        targets::add(&docker, &self.container, &targets).await?;
        let current = self.current().await;
        let before = current.as_ref().and_then(Second::of);
        let mut second = before.unwrap_or(Second::A);
        second.add_to(&mut config);
        let mut closing = false;
        if current.as_ref() != Some(&config) {
            if before.is_some() {
                second = second.other();
                config = new(&certificates)?;
                second.add_to(&mut config);
            }
            if let Some(current) = &current
                && let Err(error) = self.prefer_the_newest(&docker, current).await
            {
                tracing::warn!(
                    "some visits that start while {} changes its sites can get no answer, because \
                     its old servers still get new ones: {error:#}",
                    self.container
                );
            }
            // One with a second address tells it by itself, while it waits.
            if before.is_none() && current.as_ref().is_some_and(targets::can_close) {
                targets::close_connections(&docker, &self.container).await?;
                closing = true;
                sleep(CLOSING_TIME).await;
            }
        }
        while current.as_ref() != Some(&config) {
            let Err(error) = self.load(&config).await else { break };
            if let Some(number) = refused_pair(&error).filter(|number| *number < certificates.len())
            {
                let id = certificates.remove(number).id;
                tracing::error!("Caddy refuses the certificate {id}");
                left_out.push(id);
                config = new(&certificates)?;
                second.add_to(&mut config);
                continue;
            }
            // The first error is the one that helps.
            if closing && let Err(also) = targets::keep_connections(&docker, &self.container).await
            {
                tracing::warn!("Caddy still closes each connection after an answer: {also}");
            }
            return Err(error);
        }
        targets::replace(&docker, &self.container, &targets, &sleepers).await?;
        Ok(left_out)
    }

    async fn prefer_the_newest(&self, docker: &Docker, current: &Value) -> anyhow::Result<()> {
        let mut prefers = self.prefers.lock().await;
        let now = Some(valid_for(docker, &self.container, current).await?);
        if *prefers != now {
            prefer_the_newest(docker, &self.container).await?;
            *prefers = now;
        }
        Ok(())
    }

    /// The config that Caddy has now.
    async fn current(&self) -> Option<Value> {
        let ask = Request::get("/config/").header("Host", "localhost").body(Full::default());
        let answer = timeout(Duration::from_secs(10), self.ask(ask.ok()?)).await.ok()?.ok()?;
        serde_json::from_slice(&answer).ok()
    }

    /// The names it has a certificate for, and for how long if it is one of `wanted`.
    pub async fn certificates(
        &self,
        wanted: impl IntoIterator<Item = String>,
    ) -> Result<HashMap<String, Option<targets::Life>>> {
        targets::certificates(&self.docker()?, &self.container, wanted).await
    }

    /// Replaces Caddy's whole config, unless it is the same. Use `apply`; this is public for its
    /// tests.
    #[doc(hidden)]
    pub async fn load(&self, config: &Value) -> Result<()> {
        let sent = timeout(Duration::from_secs(60), self.post_load(config.to_string())).await;
        sent.map_err(|_| anyhow!("no answer in 60 seconds"))
            .flatten()
            .with_context(|| format!("Caddy at {} did not take the routes", self.socket.display()))
            .internal()
    }

    async fn post_load(&self, config: String) -> anyhow::Result<()> {
        let request = Request::post("/load")
            .header("Host", "localhost")
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from(config)))?;
        self.ask(request).await.map(drop)
    }

    async fn ask(&self, request: Request<Full<Bytes>>) -> anyhow::Result<Bytes> {
        self.ask_up_to(LARGEST_ANSWER, request).await
    }

    async fn ask_up_to(&self, most: usize, request: Request<Full<Bytes>>) -> anyhow::Result<Bytes> {
        let stream = UnixStream::connect(&self.socket).await?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection);
        let answer = sender.send_request(request).await?;
        let status = answer.status();
        let body = Limited::new(answer.into_body(), most).collect().await;
        let body = body.map_err(|error| anyhow!(error))?.to_bytes();
        if status != StatusCode::OK {
            return Err(anyhow!("{status}: {}", String::from_utf8_lossy(&body).trim()));
        }
        Ok(body)
    }

    /// Lets Caddy reach the apps of an environment. Doing it again changes nothing.
    pub async fn join(&self, environment_id: &str) -> Result<()> {
        let docker = self.docker()?;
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

    /// The IDs of the environments whose networks Caddy is in, also while it is stopped.
    pub(crate) async fn environments(&self) -> Result<Vec<String>> {
        let found = self.docker()?.inspect_container(&self.container, None).await;
        let found = found.with_context(|| format!("looking at {}", self.container)).internal()?;
        let networks = found.network_settings.and_then(|settings| settings.networks);
        let names = networks.unwrap_or_default().into_keys();
        // `network_name` with any ID. What else has a network, such as runners, has other IDs.
        let all = network_name("");
        Ok(names
            .filter_map(|name| name.strip_prefix(&all).map(str::to_owned))
            .filter(|id| id.starts_with("env_"))
            .collect())
    }

    /// Takes Caddy out of an environment that is gone, and removes its network. `false` if other
    /// containers still run in it. Doing it again changes nothing.
    pub async fn leave(&self, environment_id: &str) -> Result<bool> {
        let docker = self.docker()?;
        let network = network_name(environment_id);
        let status = |error: &bollard::errors::Error| match error {
            bollard::errors::Error::DockerResponseServerError { status_code, .. } => *status_code,
            _ => 0,
        };
        let request =
            NetworkDisconnectRequest { container: self.container.clone(), force: Some(true) };
        // Being in no such network is what this is for, so only removing it has to work.
        docker.disconnect_network(&network, request).await.ok();
        match docker.remove_network(&network).await {
            Ok(()) => Ok(true),
            Err(error) if status(&error) == 404 => Ok(true),
            Err(error) if status(&error) == 403 => Ok(false),
            Err(error) => {
                Err(Error::Internal(anyhow!(error).context(format!("removing {network}"))))
            }
        }
    }

    /// Runs a short command in Caddy's container. Returns its exit code and what it said, which the
    /// owner of another server can make up.
    pub(crate) async fn run(&self, command: Vec<String>) -> Result<(i64, String)> {
        let docker = self.docker()?;
        let most = (SHORT, MOST_SAID);
        let run = targets::exec(&docker, &self.container, command, Vec::new(), most);
        timeout(SHORT, run)
            .await
            .map_err(anyhow::Error::from)
            .flatten()
            .with_context(|| format!("a command in the container {}", self.container))
            .internal()
    }

    /// How many requests go on right now for one of these addresses, such as a long download or an
    /// open WebSocket.
    pub(crate) async fn open_requests(&self, hosts: &[&str]) -> Result<u64> {
        let ask = async {
            let ask = Request::get("/reverse_proxy/upstreams").header("Host", "localhost");
            let answer = self.ask_up_to(MOST_SAID, ask.body(Full::default())?);
            let all: Vec<Upstream> = serde_json::from_slice(&timeout(SHORT, answer).await??)?;
            let ours: Vec<String> = hosts.iter().map(|host| targets::placeholder(host)).collect();
            let ours = all.iter().filter(|one| ours.iter().any(|name| one.address == **name));
            anyhow::Ok(ours.fold(0, |sum, one| one.num_requests.saturating_add(sum)))
        };
        ask.await.context("asking Caddy for the open requests").internal()
    }

    /// The image it was made from, by the name that was asked for. `None` if it is not there.
    pub(crate) async fn image(&self) -> Result<Option<String>> {
        let found = crate::doctor::inspect(&self.docker()?, &self.container).await?;
        Ok(found.and_then(|found| found.config?.image))
    }

    pub(crate) fn docker(&self) -> Result<Docker> {
        let Some(socket) = &self.docker else {
            return Docker::connect_with_local_defaults().internal();
        };
        socket
            .to_str()
            .context("its path is not text")
            .and_then(|path| {
                // It names no version, because an older Docker refuses a newer one than its own.
                let docker = Docker::connect_with_host(&format!("unix://{path}"))?;
                Ok(docker.with_timeout(DOCKER_TIMEOUT))
            })
            .with_context(|| format!("Docker at {}", socket.display()))
            .internal()
    }

    async fn is_in(&self, docker: &Docker, network: &str) -> Result<bool> {
        Ok(self.networks(docker).await?.contains_key(network))
    }

    /// The gateway of the network that its published ports lead through.
    async fn gateways(&self, docker: &Docker) -> Result<Vec<String>> {
        let networks = self.networks(docker).await?;
        let first = networks.values().map(|network| network.gw_priority.unwrap_or(0)).max();
        let used = networks.into_values().filter(|net| Some(net.gw_priority.unwrap_or(0)) == first);
        let mut gateways: Vec<_> =
            used.filter_map(|net| net.gateway).filter(|gateway| !gateway.is_empty()).collect();
        // Always in the same order, so that the config stays the same.
        gateways.sort();
        Ok(gateways)
    }

    async fn networks(&self, docker: &Docker) -> Result<HashMap<String, EndpointSettings>> {
        let caddy = docker
            .inspect_container(&self.container, None)
            .await
            .with_context(|| format!("looking at the container {}", self.container))
            .internal()?;
        let networks = caddy.network_settings.and_then(|settings| settings.networks);
        Ok(networks.unwrap_or_default())
    }
}

/// Which of the certificates Caddy could not read. It counts them from 0.
fn refused_pair(error: &Error) -> Option<usize> {
    let Error::Internal(error) = error else { return None };
    let text = format!("{error:#}");
    let (_, after) = text.split_once("PEM pair ")?;
    after.split_once(':')?.0.parse().ok()
}
