use std::sync::Arc;

use podnest_actions::{Cx, LOCAL_SERVER};
use podnest_core::{Config, Error, Result, new_id};
use tokio::sync::Mutex;

use crate::{
    build::Builder,
    domains::{self, Outside},
    host::Host,
    routes::{Caddy, Tls},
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
    host: Arc<dyn Host>,
    caddy: Caddy,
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
        let caddy = caddy.with_here(domains::word(&config));
        let worker = new_id("engine");
        // Source code that a crash left behind.
        std::fs::remove_dir_all(config.data_dir.join(BUILDS)).ok();
        Self {
            cx,
            config,
            builder,
            worker,
            outside: Outside::default(),
            host,
            caddy,
            routing: Mutex::default(),
        }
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
        self.caddy(server_id)?.apply(&sites, &self.tls()).await
    }

    pub(crate) fn tls(&self) -> Tls {
        if self.config.tls_internal { Tls::Internal } else { Tls::Public { email: None } }
    }
}
