//! Takes the containers of an app out of the server's own network after it was switched off there.
//!
//! The switch restarts the app, but a deploy, a command or a server without an answer can be in
//! between. So everybody needs the permission until this has looked at the server and found nothing.

use podnest_actions::areas::{
    app_sleep::is_asleep, deploys::is_stopped, host_network, services::Found,
};
use podnest_core::{Error, Result};

use crate::{
    Engine, compose, deploy,
    host::{ContainerState, HOST_NETWORK, Host},
    work::Every,
};

inventory::submit! {
    Every { name: "host_network", seconds: 15, run: |engine| Box::pin(async move { leave(&engine).await }) }
}

/// Looks at all apps that were switched off. Those that cannot leave yet are tried again.
pub async fn leave(engine: &Engine) -> Result<()> {
    for id in host_network::all_leaving(engine.cx.db.read()).await? {
        if let Err(error) = leave_one(engine, &id).await {
            tracing::warn!("{id} is not out of the server's own network yet: {error}");
        }
    }
    Ok(())
}

async fn leave_one(engine: &Engine, id: &str) -> Result<()> {
    // Whoever starts a container of the app holds this from the look at the switch until the
    // container runs, and a deploy until it is live. So nothing new comes meanwhile.
    let Some(held) = compose::try_lock(id) else { return Ok(()) };
    let db = engine.cx.db.read();
    let found = match Found::find(db, id).await {
        // Deleted for good. `purge` removes its containers, and nobody can reach them any more.
        Err(Error::NotFound { .. }) => return forget(engine, id).await,
        found => found?,
    };
    let host = engine.host(&found.service.server_id).await?;
    let live = found.service.live_deploy_id.as_deref();
    let mut was_live = false;
    for state in there(&*host, id).await? {
        was_live |= live.is_some() && state.labels.get(deploy::DEPLOY).map(String::as_str) == live;
        if state.running || state.restarting {
            deploy::stop_container(engine, &*host, &state).await?;
        }
        host.remove(&state.id).await?;
    }
    if there(&*host, id).await?.is_empty() {
        forget(engine, id).await?;
    }
    let runs = found.service.deleted_at.is_none()
        && !is_stopped(db, id).await?
        && !is_asleep(db, id).await?;
    if let Some(live) = live.filter(|_| was_live && runs) {
        // If this fails, the repair starts it within a minute.
        let row = deploy::renew(engine, &found, &deploy::find(engine, live).await?).await?;
        deploy::start(engine, &found, &row, &held).await?;
    }
    Ok(())
}

async fn forget(engine: &Engine, id: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    host_network::left(&tx, id).await?;
    tx.commit().await
}

async fn there(host: &dyn Host, id: &str) -> Result<Vec<ContainerState>> {
    let mut all = host.list().await?;
    all.retain(|state| state.labels.get(HOST_NETWORK).is_some_and(|of| of == id));
    Ok(all)
}
