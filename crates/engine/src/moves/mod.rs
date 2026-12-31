//! What Docker has to do after an app was moved to another environment.

use podnest_actions::areas::{copies::MOVED, services::Found};
use podnest_core::{Error, Result};
use podnest_db::queue::JobKind;

use crate::{
    Engine,
    backups::with_deploy,
    commands, deploy,
    host::{ContainerState, ENVIRONMENT},
    spread,
    work::Handler,
};

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: MOVED,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["service_id"].as_str();
            moved(&engine, id.ok_or_else(|| Error::not_found("service"))?).await
        }),
    }
}

/// A container stays in the network it was made in. So the live version is made again in the new
/// one, and the others are removed: they are made again when someone goes back to them.
///
/// It can be interrupted and called again. If it stops after removing the live one, `repair` makes
/// that again too.
pub async fn moved(engine: &Engine, service_id: &str) -> Result<()> {
    let found = match Found::find_active(engine.cx.db.read(), service_id).await {
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?,
    };
    with_deploy::wait_while_going_back(engine, service_id).await?;
    let host = engine.host(&found.service.server_id).await?;
    // It could still reach the databases there.
    commands::leave(engine, &*host, &found).await?;
    let elsewhere = |state: &ContainerState| {
        let label = |name: &str| state.labels.get(name).map(String::as_str);
        label(deploy::SERVICE) == Some(service_id)
            && label(deploy::DEPLOY).is_some()
            && label(ENVIRONMENT) != Some(&*found.service.environment_id)
    };
    let old: Vec<ContainerState> = host.list().await?.into_iter().filter(elsewhere).collect();
    let live = found.service.live_deploy_id.as_deref();
    let version = |state: &ContainerState| state.labels.get(deploy::DEPLOY).cloned();
    let mut wanted = Vec::new();
    if let Some(id) =
        live.filter(|id| old.iter().any(|state| version(state).as_deref() == Some(id)))
    {
        let row = deploy::find(engine, id).await?;
        let held = crate::compose::lock_soon(service_id).await?;
        deploy::start(engine, &found, &row, &held).await?;
        // Its visitors wait, so they are not kept until it has passed its check.
        engine.apply_routes(&found.service.server_id).await?;
        deploy::check::check_wanted(engine, &*host, &row).await?;
        wanted = deploy::copies::wanted(engine, &row).await?;
    }
    // The live version may have more than it needs now.
    for state in old.iter().filter(|state| !wanted.contains(&state.name)) {
        host.remove(&state.name).await?;
    }
    spread::follow(engine, &found).await
}
