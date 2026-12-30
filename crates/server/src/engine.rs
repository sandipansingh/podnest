use std::sync::Arc;

use podnest_actions::{Cx, Registry};
use podnest_core::{Config, Result, SecretBox, SystemClock};
use podnest_db::Db;
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::Caddy,
    saml, start,
    work::Work,
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

const BUILDKIT: &str = "podnest-buildkit";

pub async fn run(config: &Config, stop: CancellationToken) -> Result<()> {
    let host = Arc::new(LocalHost::from_env(config)?);
    let work = Arc::new(OnceCell::new());
    let (own, for_apps) = (config.clone(), host.clone());
    // The database may open long after the program starts, so the rest waits for the first look.
    let look: start::Look = Arc::new(move |db| {
        let (work, config, host) = (work.clone(), own.clone(), for_apps.clone());
        Box::pin(async move {
            let (work, saml) = work.get_or_try_init(|| ready(&db, config, host)).await?;
            saml.look(&db);
            work.look().await
        })
    });
    start::run(config, host, look, stop).await
}

async fn ready(db: &Db, config: Config, host: Arc<LocalHost>) -> Result<(Work, saml::Helper)> {
    let cx = Cx {
        db: db.clone(),
        secrets: Arc::new(SecretBox::load_or_create(&config.key_file())?),
        clock: Arc::new(SystemClock),
        registry: Arc::new(Registry::collect()),
    };
    let builder = Builder::new(BUILDKIT, IDLE)?;
    if let Err(error) = builder.stop_leftovers().await {
        tracing::warn!("a build that a crash left behind may still run: {error}");
    }
    let saml = saml::Helper::new(saml::NAME, &saml::image(), &config)?;
    let caddy = Caddy::new(config.caddy_socket.clone());
    let engine = Engine::new(cx, config, host, caddy, Arc::new(builder));
    Ok((Work::new(Arc::new(engine)), saml))
}
