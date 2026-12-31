//! Going back to an earlier deploy. Nothing is built: its image, env vars and settings are still
//! there.

use podnest_actions::areas::{
    backups::refuse_while_going_back, deploys::open_env, services::Found,
    volumes::is_from_before_folders,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::deploys,
    kinds::{DeployState, ServiceKind},
    queue::JobKind,
};

use super::{
    STORAGE, check, deploy_id, find, log, spec, start,
    switch::{Who, switch_to},
    values,
};
use crate::{Engine, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: "rollback",
        run: |engine, job, _| Box::pin(async move {
            let id = deploy_id(&job)?;
            let service_id = find(&engine, id).await?.service_id;
            refuse_while_going_back(engine.cx.db.read(), &service_id).await?;
            rollback(&engine, &service_id, id).await
        }),
    }
}

/// Makes an earlier deploy live, once it runs and answers. Otherwise the live one stays.
pub async fn rollback(engine: &Engine, service_id: &str, deploy_id: &str) -> Result<()> {
    let row = find(engine, deploy_id).await?;
    if row.service_id == service_id && is_stack(engine, service_id).await? {
        return crate::compose::switch_to(engine, &row, Who::Chosen).await;
    }
    wake_to_go_live(engine, deploy_id, "go live again").await?;
    switch_to(engine, service_id, deploy_id).await
}

/// Whether a service is made of several containers.
pub(super) async fn is_stack(engine: &Engine, service_id: &str) -> Result<bool> {
    let service = Found::find(engine.cx.db.read(), service_id).await?.service;
    Ok(matches!(service.kind, ServiceKind::Compose | ServiceKind::Template))
}

/// Makes sure that a ready deploy runs and answers. Why it does not is added to its log.
/// `goal` completes "It could not …".
///
/// Refuses one that is older than a folder of the server that the app has now. It would get that
/// folder, and nobody with `servers.mount` agreed to its code.
pub(super) async fn wake(engine: &Engine, deploy_id: &str, goal: &str) -> Result<deploys::Model> {
    let row = find(engine, deploy_id).await?;
    let db = engine.cx.db.read();
    let service = Found::find_active(db, &row.service_id).await?.service;
    let is_live = service.live_deploy_id.as_ref() == Some(&row.id);
    if !is_live && is_from_before_folders(db, &service.id, &row.id).await? {
        return Err(Error::conflict(
            "This version is older than a folder of the server that the app has now, so it only \
             runs again if the owner of the install goes back to it.",
        ));
    }
    wake_to_go_live(engine, deploy_id, goal).await
}

/// The same for a version that a person makes live. The action asked for what that needs.
pub(super) async fn wake_to_go_live(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
) -> Result<deploys::Model> {
    let row = find(engine, deploy_id).await?;
    if row.state != DeployState::Ready {
        return Err(Error::conflict("Only a deploy that was ready can go live again."));
    }
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    let host = engine.host(&found.service.server_id).await?;
    let state = host.state(&row.id).await?.filter(|state| state.running);
    // One that did not sleep yet has the volumes and folders that the app had when it started.
    let awake = match state.as_ref().and_then(|state| state.labels.get(STORAGE)) {
        Some(has) => spec(engine, &found, &row).await?.labels.get(STORAGE) == Some(has),
        None => state.is_some(),
    };
    let result = async {
        if !awake {
            start(engine, &found, &row).await?;
        }
        check::check(&*host, &row).await
    }
    .await;
    let Err(error) = result else { return Ok(row) };
    // The reason can hold what the app printed.
    let hidden = values(&open_env(&engine.cx, &row)?);
    let log = log::Writer::start(engine, deploy_id, &hidden).await?;
    let reason = log.hide(&error.public_message());
    log.say(&format!("It could not {goal}: {reason}")).await;
    log.finish().await;
    if !awake {
        host.remove(&row.id).await.ok();
    }
    Err(if matches!(error, Error::Internal(_)) { error } else { Error::conflict(reason) })
}
