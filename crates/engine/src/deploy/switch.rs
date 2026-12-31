//! Which deploy visitors see. The database is changed first, then Caddy. If something stops in
//! between, `repair` brings Caddy to what the database says.

use podnest_actions::areas::{
    backups::refuse_while_going_back,
    deploys::{RUNNING, holds, is_stopped, set_stopped},
    services::Found,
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

use super::{
    alert, deploy_id,
    rollback::{is_stack, wake},
    sleep_later,
};
use crate::{Engine, work::Handler};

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
            let row = wake(&engine, &row.id, "go live").await?;
            change(&engine, &row, Who::Newer).await.map(drop)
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
    let row = super::find(engine, deploy_id).await?;
    if row.service_id != service_id {
        return Err(Error::not_found("deploy"));
    }
    change(engine, &row, Who::Chosen).await.map(drop)
}

/// Ends a deploy that passed its check. Returns whether it is live now.
pub async fn finish(engine: &Engine, row: &deploys::Model) -> Result<bool> {
    change(engine, row, Who::Automatic).await
}

pub(crate) async fn change(engine: &Engine, row: &deploys::Model, who: Who<'_>) -> Result<bool> {
    let tx = engine.cx.db.begin_write().await?;
    let (live, server_id) = save(engine, &tx, &row.id, who).await?;
    tx.commit().await?;
    if live && let Err(error) = engine.apply_routes(&server_id).await {
        // The choice is saved, so repair finishes this within a minute.
        tracing::error!("{} is live, but Caddy does not know it yet: {error}", row.id);
    }
    Ok(live)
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
            sleep_later(engine, tx, service, &last.id, super::sleep::GRACE_MS).await?;
        }
        let mut change: services::ActiveModel = service.clone().into_active_model();
        change.live_deploy_id = Set(Some(id.to_owned()));
        change.update(&**tx).await?;
    }
    Ok((live, found.service.server_id))
}
