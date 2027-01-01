//! The mode `web`: the dashboard and the API. It faces the internet and never gets Docker.

use std::net::SocketAddr;

use podnest_actions::areas::system::remember_dashboard;
use podnest_api::EngineClient;
use podnest_core::{Config, Result};
use podnest_db::Db;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub async fn run(config: &Config, stop: CancellationToken) -> Result<()> {
    let db = Db::connect(&config.database_url).await?;
    podnest_actions::seed(&db).await?;
    if let Some(host) = &config.dashboard_domain {
        remember_dashboard(&db, host).await?;
    }
    let cx = crate::cx(config, db)?;
    let (router, _) = podnest_api::app(cx, EngineClient::new(&config.engine_socket), config);
    let pages = if config.dashboard {
        crate::dashboard::router::<crate::dashboard::Files>()
    } else {
        crate::dashboard::left_out()
    };
    let router = router.merge(pages);
    let listener = TcpListener::bind(config.web_addr).await?;
    tracing::info!("web listens on {}", listener.local_addr()?);
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, service);
    // Live logs never end by themselves, so stopping does not wait for open requests forever.
    let end = async {
        stop.cancelled().await;
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    };
    tokio::select! {
        result = server.with_graceful_shutdown(stop.clone().cancelled_owned()) => Ok(result?),
        () = end => Ok(()),
    }
}
