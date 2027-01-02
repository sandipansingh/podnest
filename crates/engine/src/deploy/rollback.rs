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
use tokio::sync::OwnedMutexGuard;

use super::ending;
use super::{
    STORAGE, check, copies, deploy_id, find, log, spec, start_these, stop_first, stores,
    switch::{Who, switch_holding},
    values,
};
use crate::{Engine, compose, spread, work::Handler};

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
        return compose::switch_to(engine, &row, Who::Chosen).await;
    }
    let (row, held) = wake_to_go_live(engine, deploy_id, "go live again").await?;
    let found = Found::find_active(engine.cx.db.read(), service_id).await?;
    spread::wake(engine, &found, &row).await?;
    switch_holding(engine, service_id, deploy_id, &held).await
}

/// Whether a service is made of several containers.
pub(super) async fn is_stack(engine: &Engine, service_id: &str) -> Result<bool> {
    let service = Found::find(engine.cx.db.read(), service_id).await?.service;
    Ok(matches!(service.kind, ServiceKind::Compose | ServiceKind::Template))
}

/// An earlier version can still run, with the password that its database had then. It must start again
/// before visitors come to it.
async fn sleep_if_outdated(engine: &Engine, deploy_id: &str) -> Result<()> {
    let old = find(engine, deploy_id).await?;
    let _held = compose::lock_soon(&old.service_id).await?;
    let found = Found::find_active(engine.cx.db.read(), &old.service_id).await?;
    let is_live = found.service.live_deploy_id.as_deref() == Some(deploy_id);
    if is_live || old.state != DeployState::Ready {
        return Ok(());
    }
    if stores::is_outdated(engine, &found, &old).await? {
        let host = engine.host(&found.service.server_id).await?;
        copies::remove(&*host, &copies::names(&old)).await?;
        spread::sleep(engine, &old).await?;
    }
    Ok(())
}

/// Makes sure that a ready deploy runs and answers on the app's own server, with all of its copies.
/// Why it does not is added to its log. `goal` completes "It could not …".
///
/// Refuses one that is older than a folder of the server that the app has now. It would get that
/// folder, and nobody with `servers.mount` agreed to its code.
pub(crate) async fn wake(engine: &Engine, deploy_id: &str, goal: &str) -> Result<deploys::Model> {
    wake_if(engine, deploy_id, goal, false, usize::MAX).await.map(|(row, _)| row)
}

/// The same as `wake` for a version that goes live by itself. See `wake_if` for the guard.
pub(super) async fn wake_holding(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
) -> Result<(deploys::Model, OwnedMutexGuard<()>)> {
    wake_if(engine, deploy_id, goal, false, usize::MAX).await
}

/// The same with one copy only, for a visit to a version that is not live.
pub(super) async fn wake_one(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
) -> Result<deploys::Model> {
    let db = engine.cx.db.read();
    let found = Found::find_active(db, &find(engine, deploy_id).await?.service_id).await?;
    if stop_first::is_on(&found) && found.service.live_deploy_id.as_deref() != Some(deploy_id) {
        return Err(Error::conflict(
            "Only one version of this app may run at a time, as its settings say. This one runs \
             again if you go back to it.",
        ));
    }
    wake_if(engine, deploy_id, goal, false, 1).await.map(|(row, _)| row)
}

/// The same for a version that a person makes live. The action asked for what that needs.
pub(super) async fn wake_to_go_live(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
) -> Result<(deploys::Model, OwnedMutexGuard<()>)> {
    sleep_if_outdated(engine, deploy_id).await?;
    wake_if(engine, deploy_id, goal, true, usize::MAX).await
}

/// Whoever makes the version live next keeps the guard until that is saved. Without it, repair would
/// find the old version stopped although it is still the live one, and start it beside this one.
async fn wake_if(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
    goes_live: bool,
    most: usize,
) -> Result<(deploys::Model, OwnedMutexGuard<()>)> {
    let service_id = find(engine, deploy_id).await?.service_id;
    // Before the look: a backup stops the app while its files are copied, and a move takes it to
    // another server.
    let held = compose::lock_soon(&service_id).await?;
    let db = engine.cx.db.read();
    let mut row = find(engine, deploy_id).await?;
    let found = Found::find_active(db, &service_id).await?;
    let is_live = found.service.live_deploy_id.as_ref() == Some(&row.id);
    if !goes_live && !is_live && is_from_before_folders(db, &service_id, &row.id).await? {
        return Err(Error::conflict(
            "This version is older than a folder of the server that the app has now, so it only \
             runs again if the owner of the install goes back to it.",
        ));
    }
    if row.state != DeployState::Ready {
        return Err(Error::conflict("Only a deploy that was ready can go live again."));
    }
    let host = engine.host(&found.service.server_id).await?;
    if most > 1 {
        ending::end_now(engine, &*host, &row).await?;
    }
    let mut names = copies::wanted(engine, &row).await?;
    names.truncate(most);
    let mut missing = Vec::new();
    for name in &names {
        let state = host.state(name).await?.filter(|state| state.running);
        // One that did not sleep yet has the volumes and folders that the app had when it started.
        let awake = match state.as_ref().and_then(|state| state.labels.get(STORAGE)) {
            Some(has) => spec(engine, &found, &row).await?.labels.get(STORAGE) == Some(has),
            None => state.is_some(),
        };
        if !awake {
            missing.push(name.clone());
        }
    }
    // One that runs already has its place.
    let alone = stop_first::is_on(&found) && !is_live && !missing.is_empty();
    let instead = if alone { stop_first::live_beside(engine, &*host, &row).await? } else { None };
    let result = async {
        if alone {
            stop_first::stop_others(engine, &*host, &row).await?;
        }
        if !missing.is_empty() {
            row = stores::renew_for(engine, &found, &row, &missing).await?;
            start_these(engine, &found, &row, &missing, &held).await?;
            // It may have got a volume since the look.
            let wanted = copies::wanted(engine, &row).await?;
            names.retain(|name| wanted.contains(name));
        }
        check::check_all(&*host, &row, &names).await
    }
    .await;
    let Err(error) = result else { return Ok((row, held)) };
    // The reason can hold what the app printed.
    let hidden = values(&open_env(&engine.cx, &row)?);
    let log = log::Writer::start(engine, deploy_id, &hidden).await?;
    let reason = log.hide(&error.public_message());
    log.say(&format!("It could not {goal}: {reason}")).await;
    log.finish().await;
    copies::remove(&*host, &missing).await.ok();
    if let Some(live) = instead {
        stop_first::bring_back(engine, &live, &held).await;
    }
    Err(if matches!(error, Error::Internal(_)) { error } else { Error::conflict(reason) })
}
