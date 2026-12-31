use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use podnest_actions::{Cx, LOCAL_SERVER, areas::tunnel};
use podnest_core::{Config, Result, new_id};
use tokio::sync::Mutex;

use crate::{
    build::Builder,
    domains::{self, Outside},
    host::Host,
    repair::Memory,
    routes::{Caddy, Site, Tls},
    servers::{Places, Servers},
    sites,
    tunnel::{Follower, Tunnel},
};

/// The code of running builds, in the data folder.
pub(crate) const BUILDS: &str = "builds";

/// Everything the work of `engine` needs.
pub struct Engine {
    pub cx: Cx,
    pub config: Config,
    pub builder: Arc<Builder>,
    /// This run of the program, in the job queue.
    pub worker: String,
    /// How the domains of apps are checked. Tests put a stand-in here.
    pub outside: Outside,
    pub(crate) tunnel: Follower,
    /// Podnest's own server and all others.
    pub servers: Servers,
    pub(crate) memory: Memory,
    /// The image that scans others. Only tests set it, before the first scan.
    #[doc(hidden)]
    pub scanner: OnceLock<String>,
    /// For each server, held while its routes are read and sent, so that an older list never
    /// replaces a newer one. A server that does not answer holds up only itself.
    routing: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Engine {
    pub fn new(
        cx: Cx,
        config: Config,
        host: Arc<dyn Host>,
        caddy: Caddy,
        builder: Arc<Builder>,
    ) -> Self {
        let worker = new_id("engine");
        // Source code that a crash left behind.
        std::fs::remove_dir_all(config.data_dir.join(BUILDS)).ok();
        let tunnel = Follower::new(Tunnel::new(host.clone(), caddy.clone()), &config);
        let servers = Servers::new(cx.clone(), config.clone(), host, caddy);
        Self {
            cx,
            config,
            builder,
            worker,
            outside: Outside::default(),
            servers,
            tunnel,
            memory: Memory::default(),
            scanner: OnceLock::new(),
            routing: Mutex::default(),
        }
    }

    /// Uses a stand-in for Cloudflare. Only for tests.
    #[doc(hidden)]
    pub fn with_tunnel(self, tunnel: Follower) -> Self {
        Self { tunnel, ..self }
    }

    /// Where Podnest puts its files on other servers. For tests.
    #[doc(hidden)]
    pub fn with_places(self, places: Places) -> Self {
        Self { servers: self.servers.with_places(places), ..self }
    }

    /// The Docker of a server. Everything asks here, so that more servers need no other change.
    pub async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        self.servers.host(server_id).await
    }

    pub async fn caddy(&self, server_id: &str) -> Result<Caddy> {
        Ok(self.servers.caddy(server_id).await?.with_here(domains::word(&self.config, server_id)))
    }

    /// Makes Caddy send visitors where the database says.
    pub async fn apply_routes(&self, server_id: &str) -> Result<()> {
        let routing = self.routing.lock().await.entry(server_id.to_owned()).or_default().clone();
        let _routing = routing.lock().await;
        let sites = sites::of(self, server_id).await?;
        let gated = sites.iter().filter_map(|site| site.gate.clone()).collect();
        self.servers.let_ask(server_id, gated).await?;
        let tls = self.tls(server_id).await?;
        let behind = domains::behind_cloudflare(self.cx.db.read(), &sites).await?;
        let caddy = self.caddy(server_id).await?;
        let certificates = domains::certificate(self, server_id).await?;
        let certificates = certificates.filter(|_| self.uses_wildcard(&sites));
        caddy
            .with_cloudflare(domains::cloudflare(), behind)
            .with_certificates(certificates.into_iter().collect())
            .apply(&sites, &tls)
            .await
    }

    /// The private key goes to no server that does not need it.
    fn uses_wildcard(&self, sites: &[Site]) -> bool {
        let Some(domain) = &self.config.apps_domain else { return false };
        let names = HashSet::from([format!("*.{domain}")]);
        sites.iter().any(|site| domains::covers(&names, &site.host))
    }

    /// Whether new names below the apps domain work with HTTPS at once, without a certificate for
    /// each. The address of a single deploy is only given out then.
    pub async fn has_wildcard(&self, server_id: &str) -> Result<bool> {
        Ok(self.config.tls_internal || domains::certificate(self, server_id).await?.is_some())
    }

    pub(crate) async fn tls(&self, server_id: &str) -> Result<Tls> {
        let direct =
            if self.config.tls_internal { Tls::Internal } else { Tls::Public { email: None } };
        // Only this server can have a tunnel.
        if server_id != LOCAL_SERVER {
            return Ok(direct);
        }
        let db = self.cx.db.read();
        if tunnel::status(db).await?.is_used {
            return Ok(self.tunnel.tls());
        }
        Ok(direct)
    }
}
