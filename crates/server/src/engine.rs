use std::sync::Arc;

use async_trait::async_trait;
use podnest_actions::areas::system::OwnDomains;
use podnest_core::{Config, Error, Result};
use podnest_db::Db;
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    domains::own::{self, OwnName},
    host::{Host, LocalHost},
    monitoring::Hosts,
    routes::Caddy,
    saml, start,
    work::Work,
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

const BUILDKIT: &str = "podnest-buildkit";

/// The servers, which are known only once the database is open.
#[derive(Clone, Default)]
struct AllServers(Arc<OnceCell<Arc<Engine>>>);

#[async_trait]
impl Hosts for AllServers {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        let starting = || Error::conflict("Podnest is still starting. Try again in a moment.");
        self.0.get().ok_or_else(starting)?.host(server_id).await
    }

    async fn own_names(&self, names: &OwnDomains) -> Result<Vec<OwnName>> {
        let starting = || Error::conflict("Podnest is still starting. Try again in a moment.");
        own::check(self.0.get().ok_or_else(starting)?, names).await
    }

    fn engine(&self) -> Option<Arc<Engine>> {
        self.0.get().cloned()
    }
}

pub async fn run(config: &Config, stop: CancellationToken) -> Result<()> {
    let host = Arc::new(LocalHost::from_env(config)?);
    let work = Arc::new(OnceCell::new());
    let servers = AllServers::default();
    let (own, for_apps, known) = (config.clone(), host.clone(), servers.clone());
    // The database may open long after the program starts, so the rest waits for the first look.
    let look: start::Look = Arc::new(move |db| {
        let (work, config, host) = (work.clone(), own.clone(), for_apps.clone());
        let known = known.clone();
        Box::pin(async move {
            let (work, saml) = work.get_or_try_init(|| ready(&db, config, host, &known)).await?;
            saml.look(&db);
            work.look().await
        })
    });
    start::run(config, host, Arc::new(servers), look, stop).await
}

async fn ready(
    db: &Db,
    config: Config,
    host: Arc<LocalHost>,
    known: &AllServers,
) -> Result<(Work, saml::Helper)> {
    let cx = crate::cx(&config, db.clone())?;
    let builder = Builder::new(BUILDKIT, IDLE)?;
    if let Err(error) = builder.stop_leftovers().await {
        tracing::warn!("a build that a crash left behind may still run: {error}");
    }
    let saml = saml::Helper::new(saml::NAME, &saml::image(), &config);
    let caddy = Caddy::new(config.caddy_socket.clone());
    let engine = Arc::new(Engine::new(cx, config, host, caddy, Arc::new(builder)));
    known.0.set(engine.clone()).ok();
    Ok((Work::new(engine), saml))
}
