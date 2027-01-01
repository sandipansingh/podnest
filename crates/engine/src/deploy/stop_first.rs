//! For apps whose versions must never run together, because they lock their files or sign in
//! somewhere only once. The live version stops before another one starts, and starts again if that
//! one does not work.
//!
//! If engine ends in between, the database still names the live version, so `repair` starts it.

use podnest_actions::areas::{deploys::holds, services::Found};
use podnest_core::{Error, Result};
use podnest_db::entities::deploys;
use tokio::sync::OwnedMutexGuard;

use super::{SERVICE, find, renew, sleep::is_live, start, stop_container};
use crate::{
    Engine,
    host::{ContainerState, Host},
};

/// What may help an app with volumes that only crashes beside its live version.
pub(super) const HINT: &str = "If the app locks its files, the live version may be in the way: both \
    use the volume at the same time. Then switch on \"Stop the old version first\" in its settings.";

pub(super) fn is_on(found: &Found) -> bool {
    found.service.settings.0["stop_first"] == true
}

/// The live version, if it is another one than `row` and runs.
pub(super) async fn live_beside(
    engine: &Engine,
    host: &dyn Host,
    row: &deploys::Model,
) -> Result<Option<deploys::Model>> {
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    let Some(live) = found.service.live_deploy_id.filter(|live| *live != row.id) else {
        return Ok(None);
    };
    let others = others(host, row).await?;
    let runs = others.iter().any(|state| state.labels.get(super::DEPLOY) == Some(&live));
    if runs { find(engine, &live).await.map(Some) } else { Ok(None) }
}

/// Nothing is stopped for a version that does not go live by itself.
pub(super) async fn may_replace(
    engine: &Engine,
    row: &deploys::Model,
    live: &deploys::Model,
) -> Result<()> {
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    if live.number > row.number {
        return Err(Error::conflict(
            "A newer version is live. This one was not started, because that would stop the live one.",
        ));
    }
    if holds(&found.service, row) {
        return Err(Error::conflict(
            "Automatic deploys are paused. This version was not started, because that would stop \
             the live one. Resume automatic deploys, then deploy again.",
        ));
    }
    Ok(())
}

/// Stops every version but this one, with all copies on the app's own server.
pub(super) async fn stop_others(
    engine: &Engine,
    host: &dyn Host,
    row: &deploys::Model,
) -> Result<()> {
    for state in others(host, row).await? {
        stop_container(engine, host, &state).await?;
    }
    Ok(())
}

async fn others(host: &dyn Host, row: &deploys::Model) -> Result<Vec<ContainerState>> {
    let mut all = host.list().await?;
    all.retain(|state| {
        (state.running || state.restarting)
            && state.labels.get(SERVICE) == Some(&row.service_id)
            && state.labels.get(super::DEPLOY).is_some_and(|id| *id != row.id)
    });
    Ok(all)
}

/// Starts the live version again after another one did not take its place. The containers of that one
/// are gone by now.
pub(super) async fn bring_back(engine: &Engine, live: &deploys::Model, held: &OwnedMutexGuard<()>) {
    let started = async {
        let found = Found::find_active(engine.cx.db.read(), &live.service_id).await?;
        if is_live(engine, &found.service, live).await? {
            let live = renew(engine, &found, live).await?;
            start(engine, &found, &live, held).await?;
            engine.apply_routes(&found.service.server_id).await?;
        }
        Ok::<_, Error>(())
    };
    if let Err(error) = started.await {
        // Repair tries it again within a minute.
        tracing::error!("{} is live, but did not start again: {error}", live.id);
    }
}
