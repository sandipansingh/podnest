//! Going back to an earlier deploy. Nothing is built: its image, env vars and settings are still
//! there.

use podnest_actions::areas::{
    backups::refuse_while_going_back, deploys::open_env, services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::deploys,
    kinds::{DeployState, ServiceKind},
    queue::JobKind,
};

use super::{
    check, copies, deploy_id, find, log, start_these,
    switch::{Who, switch_to},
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
    let row = wake(engine, deploy_id, "go live again").await?;
    let found = Found::find_active(engine.cx.db.read(), service_id).await?;
    spread::wake(engine, &found, &row).await?;
    switch_to(engine, service_id, deploy_id).await
}

/// Whether a service is made of several containers.
pub(super) async fn is_stack(engine: &Engine, service_id: &str) -> Result<bool> {
    let service = Found::find(engine.cx.db.read(), service_id).await?.service;
    Ok(matches!(service.kind, ServiceKind::Compose | ServiceKind::Template))
}

/// Makes sure that a ready deploy runs and answers on the app's own server, with all of its copies.
/// Why it does not is added to its log. `goal` completes "It could not …".
pub(super) async fn wake(engine: &Engine, deploy_id: &str, goal: &str) -> Result<deploys::Model> {
    wake_some(engine, deploy_id, goal, usize::MAX).await
}

/// The same with one copy only, for a visit to a version that is not live.
pub(super) async fn wake_one(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
) -> Result<deploys::Model> {
    wake_some(engine, deploy_id, goal, 1).await
}

async fn wake_some(
    engine: &Engine,
    deploy_id: &str,
    goal: &str,
    most: usize,
) -> Result<deploys::Model> {
    let service_id = find(engine, deploy_id).await?.service_id;
    // Before the look: a backup stops the app while its files are copied, and a move takes it to
    // another server.
    let held = compose::lock_soon(&service_id).await?;
    let row = find(engine, deploy_id).await?;
    if row.state != DeployState::Ready {
        return Err(Error::conflict("Only a deploy that was ready can go live again."));
    }
    let found = Found::find_active(engine.cx.db.read(), &service_id).await?;
    let host = engine.host(&found.service.server_id).await?;
    let mut names = copies::wanted(engine, &row).await?;
    names.truncate(most);
    let missing = copies::missing(&*host, &names).await?;
    let result = async {
        if !missing.is_empty() {
            start_these(engine, &found, &row, &missing, &held).await?;
        }
        check::check_all(&*host, &row, &names).await
    }
    .await;
    let Err(error) = result else { return Ok(row) };
    // The reason can hold what the app printed.
    let hidden = values(&open_env(&engine.cx, &row)?);
    let log = log::Writer::start(engine, deploy_id, &hidden).await?;
    let reason = log.hide(&error.public_message());
    log.say(&format!("It could not {goal}: {reason}")).await;
    log.finish().await;
    copies::remove(&*host, &missing).await.ok();
    Err(if matches!(error, Error::Internal(_)) { error } else { Error::conflict(reason) })
}
