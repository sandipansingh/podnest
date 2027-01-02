//! Which deploy visitors see. The database is changed first, then Caddy. If something stops in
//! between, `repair` brings Caddy to what the database says.
//!
//! The first version of a service is the other way round, because its address leads nowhere before:
//! people open it as soon as it is ready, and Caddy needs a second to learn a new address.

use std::{
    collections::HashMap,
    pin::pin,
    sync::{MutexGuard, PoisonError},
    time::Duration,
};

use podnest_actions::areas::{
    app_sleep::{count_again, set_asleep},
    backups::{is_going_back, refuse_while_going_back},
    deploys::{RUNNING, holds, is_stopped, open_env, set_stopped},
    services::{Found, Reach},
    spread::{ask, copies_of},
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, services},
    kinds::DeployState,
    queue::JobKind,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};

use tokio::{sync::OwnedMutexGuard, time::timeout};

use super::{
    alert, deploy_id, log,
    ports::follow,
    rollback::{is_stack, wake_to_go_live},
    sleep_later, values,
};
use crate::{Engine, work::Handler};

/// How long the first version of a service waits for Caddy to know its address.
const FOR_CADDY: Duration = Duration::from_secs(15);

inventory::submit! {
    // "Resume automatic deploys" with the newest version. One that is newer still wins.
    Handler {
        kind: JobKind::Switch,
        name: "switch",
        run: |engine, job, _| Box::pin(async move {
            let row = super::find(&engine, deploy_id(&job)?).await?;
            if is_stack(&engine, &row.service_id).await? {
                return crate::compose::switch_to(&engine, &row, Who::Newer).await;
            }
            refuse_while_going_back(engine.cx.db.read(), &row.service_id).await?;
            let (row, held) = wake_to_go_live(&engine, &row.id, "go live").await?;
            let live = change(&engine, &row, Who::Newer).await?;
            // Going back may have begun meanwhile. It gives the ports to its own version.
            if live && !is_going_back(engine.cx.db.read(), &row.service_id).await? {
                take_ports(&engine, &row, &held).await;
            }
            Ok(())
        }),
    }
}

/// When a deploy may become the live one.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Who<'a> {
    /// A person chose it.
    Chosen,
    /// Not if the live one is newer.
    Newer,
    /// Also not while automatic deploys are paused, see `holds`.
    Automatic,
    /// Only while this one is live, and the app is not stopped.
    InsteadOf(&'a str),
}

/// Makes a ready deploy live, whatever its number. Its container must run.
pub async fn switch_to(engine: &Engine, service_id: &str, deploy_id: &str) -> Result<()> {
    let held = crate::compose::lock_soon(service_id).await?;
    switch_holding(engine, service_id, deploy_id, &held).await
}

/// The same for a caller that has `compose::lock` of the app.
pub(super) async fn switch_holding(
    engine: &Engine,
    service_id: &str,
    deploy_id: &str,
    held: &OwnedMutexGuard<()>,
) -> Result<()> {
    let row = super::find(engine, deploy_id).await?;
    if row.service_id != service_id {
        return Err(Error::not_found("deploy"));
    }
    if change(engine, &row, Who::Chosen).await? {
        take_ports(engine, &row, held).await;
    }
    Ok(())
}

/// Ends a deploy that passed its check. Returns whether it is live now.
pub async fn finish(engine: &Engine, row: &deploys::Model) -> Result<bool> {
    change(engine, row, Who::Automatic).await
}

pub(crate) async fn change(engine: &Engine, row: &deploys::Model, who: Who<'_>) -> Result<bool> {
    let Some(first) = First::find(engine, row, who).await? else {
        return save_and_lead(engine, row, who, None).await;
    };
    let server_id = first.server_id.clone();
    let mut leading = pin!(engine.apply_routes(&server_id));
    // A deploy does not wait for ever for a Caddy that does not answer. It is told again later.
    match timeout(FOR_CADDY, &mut leading).await {
        Ok(led) => {
            if let Err(error) = led {
                tracing::warn!("Caddy does not know {} yet: {error}", row.id);
            }
            save_and_lead(engine, row, who, Some(first)).await
        }
        Err(_) => {
            tracing::warn!("Caddy does not know {} yet: it is slow", row.id);
            // It must not be broken off: what it started in Caddy's container would go on, next to
            // that of the next change, and both write the same files.
            tokio::join!(leading, save_and_lead(engine, row, who, Some(first))).1
        }
    }
}

/// Saves the change, and then tells Caddy what the database says.
async fn save_and_lead(
    engine: &Engine,
    row: &deploys::Model,
    who: Who<'_>,
    first: Option<First<'_>>,
) -> Result<bool> {
    let saved = async {
        let tx = engine.cx.db.begin_write().await?;
        let saved = save(engine, &tx, &row.id, who).await?;
        tx.commit().await?;
        Ok(saved)
    }
    .await;
    // From here on, only the database counts.
    let was_led = first.map(|first| first.server_id.clone());
    let (live, server_id) = match saved {
        Ok(saved) => saved,
        Err(error) => {
            // Such as one that a person stopped in the last moment.
            if let Some(server_id) = was_led {
                engine.apply_routes(&server_id).await.ok();
            }
            return Err(error);
        }
    };
    if (live || was_led.is_some())
        && let Err(error) = engine.apply_routes(&server_id).await
    {
        // The choice is saved, so repair finishes this within a minute.
        tracing::error!("{} is live, but Caddy does not know it yet: {error}", row.id);
    }
    Ok(live)
}

/// The first version of a service, which Caddy may lead visitors to although the database does not
/// say so yet.
struct First<'a> {
    engine: &'a Engine,
    service_id: String,
    server_id: String,
}

impl<'a> First<'a> {
    /// `None` if this is not the first one, or does not go live.
    async fn find(engine: &'a Engine, row: &deploys::Model, who: Who<'_>) -> Result<Option<Self>> {
        let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
        let waits = who == Who::Automatic && holds(&found.service, row);
        if found.service.live_deploy_id.is_some() || waits || matches!(who, Who::InsteadOf(_)) {
            return Ok(None);
        }
        let (service_id, server_id) = (found.service.id, found.service.server_id);
        soon(engine).insert(service_id.clone(), row.id.clone());
        Ok(Some(Self { engine, service_id, server_id }))
    }
}

impl Drop for First<'_> {
    fn drop(&mut self) {
        soon(self.engine).remove(&self.service_id);
    }
}

fn soon(engine: &Engine) -> MutexGuard<'_, HashMap<String, String>> {
    engine.soon.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gives a version that just went live the ports of its app. It is live already, so whatever fails
/// here is left to the repair. `held` is `compose::lock` of the app.
pub(super) async fn take_ports(engine: &Engine, row: &deploys::Model, held: &OwnedMutexGuard<()>) {
    if let Err(error) = try_ports(engine, row, held).await {
        tracing::error!("{} is live, but not with its ports: {error}", row.id);
    }
}

async fn try_ports(
    engine: &Engine,
    row: &deploys::Model,
    held: &OwnedMutexGuard<()>,
) -> Result<()> {
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    let host = engine.host(&found.service.server_id).await?;
    if let Some(problem) = follow(engine, &*host, &found, row, held).await? {
        let hidden = values(&open_env(&engine.cx, row)?);
        let log = log::Writer::start(engine, &row.id, &hidden).await?;
        log.say(&format!("The app runs without its ports: {problem}")).await;
        log.finish().await;
    }
    Ok(())
}

async fn save(engine: &Engine, tx: &WriteTx, id: &str, who: Who<'_>) -> Result<(bool, String)> {
    let now = engine.cx.clock.now_ms();
    let row = deploys::Entity::find_by_id(id).one(&**tx).await?;
    let row = row.ok_or_else(|| Error::not_found("deploy"))?;
    let found = Found::find_active(&**tx, &row.service_id).await?;
    let service = &found.service;
    let ends = who == Who::Automatic && RUNNING.contains(&row.state);
    if !ends && row.state != DeployState::Ready {
        return Err(super::stopped());
    }
    let last = match &service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(&**tx).await?,
        None => None,
    };
    let newer = last.as_ref().is_none_or(|last| last.number < row.number);
    let live = match who {
        Who::Chosen => true,
        Who::Newer => newer,
        Who::Automatic => newer && !holds(service, &row),
        Who::InsteadOf(other) => {
            service.live_deploy_id.as_deref() == Some(other)
                && !is_stopped(&**tx, &service.id).await?
        }
    };
    let mut change = row.clone().into_active_model();
    if ends {
        change.state = Set(DeployState::Ready);
        change.ready_at = Set(Some(now));
    }
    if live {
        change.live_at = Set(Some(now));
        // It runs, and people want to see what is new.
        set_asleep(tx, &service.id, false).await?;
        count_again(tx, &service.id, now).await?;
    }
    if ends || live {
        change.update(&**tx).await?;
    }
    // A person stopped the app. Only a version that a person chose starts it again: the others come
    // from a push or an AI, and those may not undo a stop.
    if live && who == Who::Automatic && is_stopped(&**tx, &service.id).await? {
        sleep_later(engine, tx, service, id, 0).await?;
    } else if live {
        set_stopped(tx, &service.id, false).await?;
        if ends {
            alert::worked(engine, tx, &row, &found).await?;
        }
    }
    if live && !copies_of(&**tx, &service.id).await?.is_empty() {
        // The other servers may still miss this version.
        ask(&engine.cx, tx, service).await?;
    }
    if !live {
        sleep_later(engine, tx, service, id, 0).await?;
    } else if last.as_ref().is_none_or(|last| last.id != id) {
        if let Some(last) = last {
            // It has no visitors who could still wait for an answer, and two chat bots would both
            // write one.
            let grace = if Reach::opens_no_port(&last) { 0 } else { super::sleep::GRACE_MS };
            sleep_later(engine, tx, service, &last.id, grace).await?;
        }
        let mut change: services::ActiveModel = service.clone().into_active_model();
        change.live_deploy_id = Set(Some(id.to_owned()));
        change.update(&**tx).await?;
    }
    Ok((live, found.service.server_id))
}
