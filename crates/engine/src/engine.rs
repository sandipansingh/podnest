use std::sync::Arc;

use podnest_actions::{Cx, LOCAL_SERVER, areas::tunnel};
use podnest_core::{Config, Error, Result, new_id};
use tokio::sync::Mutex;

use crate::{
    build::Builder,
    host::Host,
    routes::{Caddy, Tls},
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
    host: Arc<dyn Host>,
    caddy: Caddy,
    pub(crate) tunnel: Follower,
    /// Held while the routes are read and sent, so that an older list never replaces a newer one.
    routing: Mutex<()>,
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
        Self { cx, config, builder, worker, host, caddy, tunnel, routing: Mutex::default() }
    }

    /// Uses a stand-in for Cloudflare. Only for tests.
    #[doc(hidden)]
    pub fn with_tunnel(self, tunnel: Follower) -> Self {
        Self { tunnel, ..self }
    }

    /// The Docker of a server. Everything asks here, so that more servers need no other change.
    pub fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        if server_id == LOCAL_SERVER { Ok(self.host.clone()) } else { Err(Error::NotBuiltYet) }
    }

    pub fn caddy(&self, server_id: &str) -> Result<Caddy> {
        if server_id == LOCAL_SERVER { Ok(self.caddy.clone()) } else { Err(Error::NotBuiltYet) }
    }

    /// Makes Caddy send visitors where the database says.
    pub async fn apply_routes(&self, server_id: &str) -> Result<()> {
        let _routing = self.routing.lock().await;
        let sites = sites::of(self, server_id).await?;
        let tls = self.tls(server_id).await?;
        self.caddy(server_id)?.apply(&sites, &tls).await
    }

    async fn tls(&self, server_id: &str) -> Result<Tls> {
        // Only this server can have a tunnel.
        if server_id == LOCAL_SERVER && tunnel::status(self.cx.db.read()).await?.is_used {
            return Ok(self.tunnel.tls());
        }
        Ok(if self.config.tls_internal { Tls::Internal } else { Tls::Public { email: None } })
    }
}
