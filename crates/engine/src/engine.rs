use std::sync::Arc;

use podnest_actions::{Cx, LOCAL_SERVER};
use podnest_core::{Config, Error, Result, new_id};
use tokio::sync::Mutex;

use crate::{
    build::Builder,
    host::Host,
    routes::{Caddy, Tls},
    sites,
};

/// Everything the work of `engine` needs.
pub struct Engine {
    pub cx: Cx,
    pub config: Config,
    pub builder: Arc<Builder>,
    /// This run of the program, in the job queue.
    pub worker: String,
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
        let worker = new_id("engine");
        Self { cx, config, builder, worker, host, caddy, routing: Mutex::default() }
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

    fn tls(&self) -> Tls {
        if self.config.tls_internal { Tls::Internal } else { Tls::Public { email: None } }
    }
}
