use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use podnest_actions::{
    Cx, LOCAL_SERVER,
    areas::{fronts, tunnel},
};
use podnest_core::{Config, Result, new_id};
use tokio::sync::{Mutex, RwLock};

use crate::{
    build::Builder,
    compose,
    deploy::checking::Checking,
    domains::{self, Outside},
    host::Host,
    outside_sites,
    repair::Memory,
    routes::{Caddy, Certificate, Site, Tls},
    servers::{Places, Servers},
    site_rules::certificates,
    sites, spread,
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
    /// One move to another server at a time, because each sends a whole image. It also keeps the
    /// clean-up of old servers from removing what a move back needs. Who only reads where apps are
    /// shares it.
    #[doc(hidden)]
    pub moving: RwLock<()>,
    /// The app and the server whose data is just being copied away, so nothing may change it there.
    pub(crate) taken: std::sync::Mutex<Option<(String, String)>>,
    /// The image that scans others. Only tests set it, before the first scan.
    #[doc(hidden)]
    pub scanner: OnceLock<String>,
    /// The image of Podnest itself, without a tag. Only tests set it.
    #[doc(hidden)]
    pub own_image: OnceLock<String>,
    /// For each server, held while its routes are read and sent, so that an older list never
    /// replaces a newer one. A server that does not answer holds up only itself.
    routing: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The first versions of services that go live in a moment, by the ID of the service. Caddy
    /// already leads visitors to them.
    pub(crate) soon: std::sync::Mutex<HashMap<String, String>>,
    pub(crate) checking: Checking,
    pub(crate) outside_sites: outside_sites::Memory,
    /// The certificates that the Caddy of a server refused: the ID and the chain.
    pub(crate) refused: Mutex<HashMap<String, Vec<(String, String)>>>,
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
            moving: RwLock::default(),
            taken: std::sync::Mutex::default(),
            scanner: OnceLock::new(),
            own_image: OnceLock::new(),
            routing: Mutex::default(),
            soon: std::sync::Mutex::default(),
            checking: Checking::default(),
            outside_sites: outside_sites::Memory::default(),
            refused: Mutex::default(),
        }
    }

    /// How many deploys only wait for their app now. For tests.
    #[doc(hidden)]
    pub fn checking(&self) -> usize {
        self.checking.all().len()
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
        self.apply_own_routes(server_id).await?;
        let front = fronts::all(self.cx.db.read()).await?.remove(server_id);
        if let Some(front) = front
            && let Err(error) = self.apply_own_routes(&front).await
        {
            // It may be away. Repair tries again, and the sites that it has already still work.
            tracing::warn!("{front} does not know all sites behind it yet: {error}");
        }
        Ok(())
    }

    async fn apply_own_routes(&self, server_id: &str) -> Result<()> {
        let routing = self.routing.lock().await.entry(server_id.to_owned()).or_default().clone();
        let _routing = routing.lock().await;
        let sites = sites::of(self, server_id).await?;
        let sleep = |site: &Site| site.sleep.as_ref().map(|sleep| sleep.service_id.clone());
        let gated = sites.iter().flat_map(|site| [site.gate.clone(), sleep(site)]);
        let gated = gated.flatten().collect();
        self.servers.let_ask(server_id, gated).await?;
        let tls = self.tls(server_id).await?;
        let behind = domains::behind_cloudflare(self.cx.db.read(), &sites).await?;
        let caddy = self.caddy(server_id).await?.with_cloudflare(domains::cloudflare(), behind);
        // They stand in front of this server. Others have their own ways to the internet.
        let proxies = if server_id == LOCAL_SERVER { self.config.proxies.clone() } else { vec![] };
        let caddy = caddy.with_proxies(proxies);
        let caddy = caddy.with_shares(spread::of(self, server_id).await?);
        let caddy = caddy.with_plain(domains::plain(self.cx.db.read()).await?);
        let caddy = caddy.with_grpc(sites::speaks_grpc(self, server_id).await?);
        let caddy = caddy.with_copies(compose::shared_names(self, server_id).await?);
        let front = fronts::of(&self.cx, server_id).await?;
        let caddy = caddy.with_front(front.map(|front| front.key));
        // Trying again what Caddy refused would end busy connections each time, for nothing.
        let mut refused = self.refused.lock().await.remove(server_id).unwrap_or_default();
        let mut all = certificates::of(self, &sites).await?;
        // The one for the apps domain is not from a person, but Caddy gets it the same way.
        let wildcard = domains::certificate(self, server_id).await?;
        all.extend(wildcard.filter(|_| self.uses_wildcard(&sites)));
        refused.retain(|(id, chain)| all.iter().any(|one| one.id == *id && one.chain == *chain));
        let new: Vec<_> = all
            .iter()
            .filter(|one| !refused.iter().any(|(id, _)| *id == one.id))
            .cloned()
            .collect();
        let result = caddy.apply_with(&sites, &tls, new).await;
        let left_out = result.as_deref().unwrap_or_default();
        let left_out = all.into_iter().filter(|one| left_out.contains(&one.id));
        refused.extend(left_out.map(|one| (one.id, one.chain)));
        self.refused.lock().await.insert(server_id.to_owned(), refused);
        result.map(drop)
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
        if self.config.tls_internal {
            return Ok(true);
        }
        let refused = self.refused.lock().await.get(server_id).cloned().unwrap_or_default();
        let got = domains::certificate(self, server_id).await?;
        // A renewed one counts again.
        let same = |got: &Certificate| {
            refused.iter().any(|(id, chain)| *id == got.id && *chain == got.chain)
        };
        Ok(got.is_some_and(|got| !same(&got)))
    }

    pub(crate) async fn tls(&self, server_id: &str) -> Result<Tls> {
        let direct = without_tunnel(&self.config);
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

fn without_tunnel(config: &Config) -> Tls {
    if config.tls_internal {
        return Tls::Internal;
    }
    Tls::Public { email: config.certificate_email.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_source_of_certificates_needs_an_email_address() {
        let mut config = Config::default();
        assert!(matches!(without_tunnel(&config), Tls::Public { email: None }));
        config.certificate_email = Some("a@b.test".into());
        let public = without_tunnel(&config);
        assert!(matches!(public, Tls::Public { email: Some(email) } if email == "a@b.test"));
        config.tls_internal = true;
        assert!(matches!(without_tunnel(&config), Tls::Internal));
    }
}
