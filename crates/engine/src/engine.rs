use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use podnest_actions::Cx;
use podnest_core::{Config, Result, new_id};
use tokio::sync::Mutex;

use crate::{
    build::Builder,
    domains::{self, Outside},
    host::Host,
    routes::{Caddy, Site, Tls},
    servers::{Places, Servers},
    sites,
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
    /// Podnest's own server and all others.
    pub servers: Servers,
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
        let servers = Servers::new(cx.clone(), config.clone(), host, caddy);
        let (outside, routing) = (Outside::default(), Mutex::default());
        Self { cx, config, builder, worker, outside, servers, routing }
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
        let certificates = domains::certificate(self).await?.filter(|_| self.uses_wildcard(&sites));
        let caddy = self.caddy(server_id).await?;
        caddy.with_certificates(certificates.into_iter().collect()).apply(&sites, &self.tls()).await
    }

    /// The private key goes to no server that does not need it.
    fn uses_wildcard(&self, sites: &[Site]) -> bool {
        let Some(domain) = &self.config.apps_domain else { return false };
        let names = HashSet::from([format!("*.{domain}")]);
        sites.iter().any(|site| domains::covers(&names, &site.host))
    }

    /// Whether new names below the apps domain work with HTTPS at once, without a certificate for
    /// each. The address of a single deploy is only given out then.
    pub async fn has_wildcard(&self, _server_id: &str) -> Result<bool> {
        Ok(self.config.tls_internal || domains::certificate(self).await?.is_some())
    }

    pub(crate) fn tls(&self) -> Tls {
        if self.config.tls_internal { Tls::Internal } else { Tls::Public { email: None } }
    }
}
