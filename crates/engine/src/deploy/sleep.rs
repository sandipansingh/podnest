//! Versions that are not live are stopped. Their images stay, so that going back is quick.

use std::time::Duration;

use futures_util::future::join_all;
use podnest_actions::areas::{
    app_sleep::is_asleep,
    deploys::{RUNNING, is_stopped, switch_group},
    services::{AppSettings, Found},
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, services},
    kinds::DeployState,
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
};
use serde_json::json;

use super::{copies, deploy_id, find, renew, start};
use crate::{
    Engine, compose,
    host::{ContainerState, Host},
    spread,
    work::Handler,
};

/// The time an old version gets to finish its open requests.
pub(crate) const GRACE_MS: i64 = 30_000;
/// The name of the job's handler.
pub(super) const SLEEP: &str = "sleep";
/// The time an app gets to end well.
const STOP: Duration = Duration::from_secs(10);
/// Besides the live one.
const IMAGES_KEPT: usize = 10;

/// Stops all copies of a version at once. One that is gone is fine too. Returns whether one was
/// running.
pub(crate) async fn stop_version(host: &dyn Host, row: &deploys::Model) -> Result<bool> {
    let names = copies::names(row);
    let stops = names.iter().map(async |name| {
        if !host.state(name).await?.is_some_and(|state| state.running || state.restarting) {
            return Ok(false);
        }
        stop_one(host, name, stop_time(row)).await.map(|()| true)
    });
    let stopped: Result<Vec<bool>> = join_all(stops).await.into_iter().collect();
    Ok(stopped?.contains(&true))
}

/// For those who start a live version without waiting in line with the switches of its app. Whoever
/// stops the app does not wait for them, and may have found nothing that runs yet. So they ask again
/// when it runs: it stops if a person stopped or deleted the app meanwhile. Returns whether it is off.
///
/// An app that goes back with its database is not off: the way back itself starts a version this way.
/// It waits for `compose::lock` before it stops the app, so only who starts one without that lock has
/// to ask for it too.
pub(crate) async fn stop_if_off(
    engine: &Engine,
    host: &dyn Host,
    row: &deploys::Model,
) -> Result<bool> {
    let (db, id) = (engine.cx.db.read(), &row.service_id);
    let service = services::Entity::find_by_id(id).one(db).await?;
    let off =
        service.is_none_or(|service| service.deleted_at.is_some()) || is_stopped(db, id).await?;
    if off {
        stop_version(host, row).await?;
    }
    Ok(off)
}

async fn stop_one(host: &dyn Host, name: &str, time: Duration) -> Result<()> {
    match host.stop(name, time).await {
        Err(Error::NotFound { .. }) => Ok(()),
        stopped => stopped,
    }
}

/// The same for one of the containers of an app.
pub(crate) async fn stop_container(
    engine: &Engine,
    host: &dyn Host,
    state: &ContainerState,
) -> Result<()> {
    let row = match state.labels.get(super::DEPLOY) {
        Some(id) => deploys::Entity::find_by_id(id).one(engine.cx.db.read()).await?,
        None => None,
    };
    // Its deploy can be gone already.
    stop_one(host, &state.id, row.as_ref().map_or(STOP, stop_time)).await
}

/// The time that an app gets to end well.
pub(crate) fn stop_time(row: &deploys::Model) -> Duration {
    let settings = AppSettings::read(&row.settings.0).ok();
    let seconds = settings.and_then(|settings| settings.docker.stop_seconds);
    seconds.map_or(STOP, |seconds| Duration::from_secs(seconds.into()))
}

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: SLEEP,
        run: |engine, job, _| Box::pin(async move { sleep(&engine, deploy_id(&job)?).await }),
    }
}

/// Stops a version after a while. It waits in line with the switches of its service, so it can
/// never stop one that is just going live.
pub async fn sleep_later(
    engine: &Engine,
    tx: &WriteTx,
    service: &services::Model,
    deploy_id: &str,
    after_ms: i64,
) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({ "handler": SLEEP, "deploy_id": deploy_id }),
        server_id: service.server_id.clone(),
        group_key: Some(switch_group(&service.id)),
        run_at_ms: engine.cx.clock.now_ms() + after_ms,
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

async fn sleep(engine: &Engine, deploy_id: &str) -> Result<()> {
    let row = find(engine, deploy_id).await?;
    let db = engine.cx.db.read();
    let service = services::Entity::find_by_id(&row.service_id).one(db).await?;
    let Some(service) = service else { return Ok(()) };
    if is_live(engine, &service, &row).await? || RUNNING.contains(&row.state) {
        return Ok(());
    }
    let host = engine.host(&service.server_id).await?;
    if stop_version(&*host, &row).await? {
        // Stopping takes a while, and a person may have undone the delete meanwhile. Whoever looked
        // then still saw it running.
        let now = services::Entity::find_by_id(&row.service_id).one(db).await?;
        if let Some(now) = now
            && is_live(engine, &now, &row).await?
        {
            let found = Found::find_active(db, &row.service_id).await?;
            let held = compose::lock_soon(&row.service_id).await?;
            let row = renew(engine, &found, &row).await?;
            return start(engine, &found, &row, &held).await;
        }
    }
    spread::sleep(engine, &row).await?;
    remove_old(engine, &service).await
}

/// Whether it has to run.
async fn is_live(engine: &Engine, service: &services::Model, row: &deploys::Model) -> Result<bool> {
    let live = service.live_deploy_id.as_ref() == Some(&row.id) && service.deleted_at.is_none();
    let db = engine.cx.db.read();
    Ok(live && !is_stopped(db, &service.id).await? && !is_asleep(db, &service.id).await?)
}

/// Only the last versions can come back, because images are what fills a disk.
async fn remove_old(engine: &Engine, service: &services::Model) -> Result<()> {
    let old: Vec<deploys::Model> = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&service.id))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .filter(deploys::Column::Image.is_not_null())
        .order_by_desc(deploys::Column::Number)
        .all(engine.cx.db.read())
        .await?
        .into_iter()
        .filter(|row| service.live_deploy_id.as_ref() != Some(&row.id))
        .skip(IMAGES_KEPT)
        .collect();
    let host = engine.host(&service.server_id).await?;
    spread::remove(engine, &service.id, &old).await?;
    for row in old {
        copies::remove(&*host, &copies::names(&row)).await?;
        host.remove_image(row.image.as_deref().unwrap_or_default()).await?;
        let tx = engine.cx.db.begin_write().await?;
        let mut row = row.into_active_model();
        row.image = Set(None);
        row.update(&*tx).await?;
        tx.commit().await?;
    }
    Ok(())
}
