//! Stops, starts and restarts the live version of an app, after a person asked for it.

use podnest_actions::areas::{
    backups::refuse_while_going_back,
    deploys::{POWER, is_stopped},
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::queue::JobKind;

use super::{rollback, sleep::stop_time};
use crate::{Engine, server_moves, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: POWER,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["service_id"].as_str().ok_or_else(|| Error::not_found("service"))?;
            follow(&engine, id, job.payload["restart"] == true).await
        }),
    }
}

/// Makes the live version what the database says now. Later jobs may have changed that already.
async fn follow(engine: &Engine, service_id: &str, restart: bool) -> Result<()> {
    let db = engine.cx.db.read();
    let found = match Found::find_active(db, service_id).await {
        // Its delete stops it.
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?,
    };
    let Some(live) = found.service.live_deploy_id else { return Ok(()) };
    let server = &found.service.server_id;
    let stopped = is_stopped(db, service_id).await?;
    if stopped {
        // First the page that says so, then the app.
        engine.apply_routes(server).await?;
    }
    if stopped || restart {
        engine
            .host(server)
            .await?
            .stop(&live, stop_time(&super::find(engine, &live).await?))
            .await
            .or_else(|error| match error {
                Error::NotFound { .. } => Ok(()),
                error => Err(error),
            })?;
    }
    if stopped {
        return server_moves::follow(engine, service_id).await;
    }
    // The way back starts the right version by itself.
    refuse_while_going_back(db, service_id).await?;
    let woken = rollback::wake(engine, &live, "start").await;
    // Also if it does not answer: it is live, and repair goes on trying.
    engine.apply_routes(server).await?;
    server_moves::follow(engine, service_id).await?;
    woken.map(drop)
}
