//! Gives graphics cards to apps that ask for them.

pub mod look;

use podnest_actions::areas::{
    gpu::{self, LOOK, ServerGpus},
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::queue::JobKind;

use crate::{Engine, host::Host, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: LOOK,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["server_id"].as_str().ok_or_else(|| Error::not_found("server"))?;
            find(&engine, &*engine.host(id).await?, id).await.map(drop)
        }),
    }
}

/// Looks at a server and saves what is there.
async fn find(engine: &Engine, host: &dyn Host, server_id: &str) -> Result<ServerGpus> {
    let found = ServerGpus { looked_at: engine.cx.clock.now_ms(), ..host.gpus().await? };
    let tx = engine.cx.db.begin_write().await?;
    gpu::save_found(&tx, server_id, &found).await?;
    tx.commit().await?;
    Ok(found)
}

/// The cards for an app that starts now. Asks the server only if the app needs one.
pub(crate) async fn cards(engine: &Engine, host: &dyn Host, app: &Found) -> Result<Vec<String>> {
    let (db, service) = (engine.cx.db.read(), &app.service);
    let count = gpu::wanted(db, &service.id).await?;
    let server = if count > 0 {
        gpu::check_team(db, app).await?;
        // Each time, because a card or the driver may be gone since the last start.
        find(engine, host, &service.server_id).await?
    } else if gpu::chosen(db, &service.id).await?.is_some() {
        ServerGpus::default()
    } else {
        return Ok(Vec::new());
    };
    let tx = engine.cx.db.begin_write().await?;
    let cards = gpu::choose(&tx, service, count, &server).await?;
    tx.commit().await?;
    Ok(cards)
}
