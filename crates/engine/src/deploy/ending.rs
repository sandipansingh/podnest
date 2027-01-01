//! Old versions that may finish a long piece of work, such as a queue worker with a job of 15
//! minutes.
//!
//! The switches of an app wait in line, so nothing in that line may take long. An old version with
//! more than a minute to end gets its signal there, and a job outside of it looks every few seconds
//! whether it has ended. Everything else that stops an app gives it a minute at most.

use std::{collections::HashSet, time::Duration};

use futures_util::future::join_all;
use podnest_actions::areas::{
    deploys::{ENDING, is_stopped},
    teams::limits,
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, jobs, services},
    kinds::JobState,
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde_json::json;
use tokio::time::timeout;

use super::{
    copies, deploy_id, find,
    sleep::{LONGEST_WAIT, is_live, wanted_time},
};
use crate::{Engine, host::Host, make_room, work::Handler};

const LOOK_EVERY_MS: i64 = 5_000;
/// Each uses the whole memory of the app once more, so it also has to fit in the limits of the team.
/// Of one more, the time is a minute.
const MOST: u64 = 3;
/// Docker has the order long before.
const TO_SAY: Duration = Duration::from_secs(3);

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: ENDING,
        run: |engine, job, _| Box::pin(async move { look(&engine, &job).await }),
    }
}

fn group_of(service_id: &str, deploy_id: &str) -> String {
    format!("{ENDING}:{service_id}:{deploy_id}")
}

/// Whether an old version finishes its work now.
pub(crate) async fn is_ending(db: &impl ConnectionTrait, deploy_id: &str) -> Result<bool> {
    let Some(row) = deploys::Entity::find_by_id(deploy_id).one(db).await? else {
        return Ok(false);
    };
    Ok(count(db, &group_of(&row.service_id, deploy_id)).await? > 0)
}

async fn count(db: &impl ConnectionTrait, group: &str) -> Result<u64> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.starts_with(group))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.count(db).await?)
}

/// Lets a version end that has more than a minute for it. Returns whether it does. It does not wait
/// for its end.
pub(super) async fn begin(
    engine: &Engine,
    host: &dyn Host,
    service: &services::Model,
    row: &deploys::Model,
) -> Result<bool> {
    let time = wanted_time(row);
    let db = engine.cx.db.read();
    if time <= LONGEST_WAIT || service.deleted_at.is_some() || is_stopped(db, &service.id).await? {
        return Ok(false);
    }
    if is_ending(db, &row.id).await? {
        return Ok(true);
    }
    if count(db, &group_of(&service.id, "")).await? >= MOST {
        return Ok(false);
    }
    // By the ID, because the same version can come back under the same name.
    let ids = running(host, row).await?;
    if ids.is_empty() {
        return Ok(false);
    }
    let now = engine.cx.clock.now_ms();
    let until = now + i64::try_from(time.as_millis()).unwrap_or(i64::MAX / 2);
    let job = NewJob {
        kind: JobKind::Check,
        payload: json!({
            "handler": ENDING, "deploy_id": row.id, "containers": ids, "since": now,
            "until": until
        }),
        server_id: service.server_id.clone(),
        group_key: Some(group_of(&service.id, &row.id)),
        run_at_ms: now + LOOK_EVERY_MS,
    };
    let tx = engine.cx.db.begin_write().await?;
    if !limits::fits_beside(&tx, service, row).await? {
        return Ok(false);
    }
    queue::enqueue(&tx, job).await?;
    tx.commit().await?;
    let stops = ids.iter().map(async |id| {
        // Docker goes on with it although nobody waits for the answer.
        if let Ok(Err(error)) = timeout(TO_SAY, host.stop(id, time)).await {
            tracing::warn!("an old version did not get its signal: {error}");
        }
    });
    join_all(stops).await;
    Ok(true)
}

async fn running(host: &dyn Host, row: &deploys::Model) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for name in copies::names(row) {
        if let Some(state) = host.state(&name).await?
            && (state.running || state.restarting)
        {
            ids.push(state.id);
        }
    }
    Ok(ids)
}

async fn look(engine: &Engine, job: &Job) -> Result<()> {
    let row = find(engine, deploy_id(job)?).await?;
    let db = engine.cx.db.read();
    let Some(service) = services::Entity::find_by_id(&row.service_id).one(db).await? else {
        return Ok(());
    };
    let host = engine.host(&job.server_id).await?;
    let began: HashSet<&str> = job.payload["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str())
        .collect();
    let mut left = running(&*host, &row).await?;
    left.retain(|id| began.contains(&**id));
    let now = engine.cx.clock.now_ms();
    // Who stops an app wants all of it to end.
    let soon = service.deleted_at.is_some() || is_stopped(db, &service.id).await?;
    let (field, more) =
        if soon { ("since", LONGEST_WAIT.as_millis() as i64) } else { ("until", 0) };
    let over = job.payload[field].as_i64().is_none_or(|at| at + more < now);
    if !left.is_empty() && !over {
        queue::postpone(&engine.cx.db, job, &engine.worker, now + LOOK_EVERY_MS).await?;
        return Ok(());
    }
    for id in &left {
        host.stop(id, Duration::ZERO).await?;
    }
    if is_live(engine, &service, &row).await? {
        return Ok(());
    }
    make_room::keep(engine, &service.id, false, Some(&row.id)).await
}

/// Ends a version at once that still finishes its work, because it has to run again. Starting a
/// container that got its signal would do nothing, and it would end a moment later.
pub(super) async fn end_now(engine: &Engine, host: &dyn Host, row: &deploys::Model) -> Result<()> {
    let db = engine.cx.db.read();
    if !is_ending(db, &row.id).await? {
        return Ok(());
    }
    for id in running(host, row).await? {
        host.stop(&id, Duration::ZERO).await?;
    }
    let tx = engine.cx.db.begin_write().await?;
    queue::cancel_waiting(&tx, &group_of(&row.service_id, &row.id)).await?;
    tx.commit().await?;
    Ok(())
}
