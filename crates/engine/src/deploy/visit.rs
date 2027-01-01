//! Old versions wake up for whoever opens their own address, and sleep again after a while.

use std::time::Duration;

use podnest_actions::areas::{
    backups::is_going_back,
    deploys::{RUNNING, WAKE, is_stopped, must_sleep, switch_group},
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{jobs, services},
    kinds::JobState,
    queue::{Job, JobKind, postpone},
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr,
    },
};

use tokio::time::sleep;

use super::{deploy_id, find, rollback, sleep::SLEEP, sleep_later, stop_version};
use crate::{Engine, compose, work::Handler};

const AWAKE_MS: i64 = 30 * 60_000;
/// On one server, besides the live ones.
const MOST_AWAKE: usize = 5;
/// While less memory than this is free, only one is awake.
const SHORT_OF_MEMORY: u64 = 512 * 1024 * 1024;

inventory::submit! {
    Handler {
        // Visitors cause these, so they never take the place of what a person asked for.
        kind: JobKind::Wake,
        name: WAKE,
        run: |engine, job, _| Box::pin(async move { visit(&engine, &job).await }),
    }
}

/// The longest that a visit may wait for a version, whatever its settings say. The places for this
/// are for all teams of a server.
pub(crate) const LONGEST_WAKE: Duration = Duration::from_secs(90);
const TRY_AGAIN_MS: i64 = 5_000;

/// For a wake that cannot be done yet, such as while the files of the app are copied. The one job
/// waits, or every question of a visitor would make a new one.
pub(crate) async fn wake_again_later(engine: &Engine, job: &Job) -> Result<()> {
    let at = engine.cx.clock.now_ms() + TRY_AGAIN_MS;
    postpone(&engine.cx.db, job, &engine.worker, at).await.map(drop)
}

async fn visit(engine: &Engine, job: &Job) -> Result<()> {
    let id = deploy_id(job)?;
    let row = find(engine, id).await?;
    let service = services::Entity::find_by_id(&row.service_id).one(engine.cx.db.read()).await?;
    // Meanwhile it may have become the live one, or be on its way there.
    let Some(service) = service.filter(|service| service.live_deploy_id.as_deref() != Some(id))
    else {
        return Ok(());
    };
    if RUNNING.contains(&row.state) {
        return Ok(());
    }
    if compose::try_lock(&service.id).is_none() {
        return wake_again_later(engine, job).await;
    }
    let host = engine.host(&service.server_id).await?;
    let usage = host.server_usage().await?;
    let free = usage.memory_total_bytes.saturating_sub(usage.memory_used_bytes);
    let most = if free < SHORT_OF_MEMORY { 1 } else { MOST_AWAKE };

    // Before it starts, so that also after a crash something puts it to sleep.
    let tx = engine.cx.db.begin_write().await?;
    let awake = awake(&tx, &service.server_id).await?;
    let others: Vec<_> = awake.iter().filter(|job| job.payload.0["deploy_id"] != id).collect();
    let too_many = (others.len() + 1).saturating_sub(most);
    for job in &others[..too_many] {
        sleep_at(&tx, job, engine.cx.clock.now_ms()).await?;
    }
    if others.len() == awake.len() {
        sleep_later(engine, &tx, &service, id, AWAKE_MS).await?;
    }
    tx.commit().await?;
    let db = engine.cx.db.read();
    // The visitor asked a moment ago.
    if must_sleep(db, &service.id).await? || is_stopped(db, &service.id).await? {
        return Ok(());
    }
    // Dropped in the middle, it is like after a crash, and the next start cleans up.
    let woken = tokio::select! {
        woken = rollback::wake_one(engine, id, "wake up") => woken.map(drop),
        waits = person_waits(engine, &service.id) => waits,
        () = sleep(LONGEST_WAKE) => {
            let seconds = LONGEST_WAKE.as_secs();
            Err(Error::conflict(format!("It did not answer within {seconds} seconds.")))
        }
    };
    // The way back stops every version once, and this one may have started right after that.
    if is_going_back(db, &service.id).await? {
        return stop_version(&*host, &row).await.map(drop);
    }
    woken
}

/// Returns once a switch of this service is due, or it goes back with its database. An old version
/// that hangs must not hold it up.
pub(crate) async fn person_waits(engine: &Engine, service_id: &str) -> Result<()> {
    loop {
        sleep(Duration::from_secs(1)).await;
        if is_going_back(engine.cx.db.read(), service_id).await? {
            return Ok(());
        }
        if is_due(engine.cx.db.read(), service_id, engine.cx.clock.now_ms()).await? {
            return Ok(());
        }
    }
}

/// Whether a switch of this service waits for its turn. Going to sleep is none: a visit itself may
/// have just asked for it, to make room.
async fn is_due(db: &impl ConnectionTrait, service_id: &str, now_ms: i64) -> Result<bool> {
    let due = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(service_id)))
        .filter(jobs::Column::Kind.eq(JobKind::Switch))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .filter(jobs::Column::RunAt.lte(now_ms))
        .all(db)
        .await?;
    Ok(due.iter().any(|job| job.payload.0["handler"] != SLEEP))
}

/// The versions that sleep later, the oldest first. All that are awake without being live have such
/// a job, because repair makes one for each that has none.
async fn awake(tx: &WriteTx, server_id: &str) -> Result<Vec<jobs::Model>> {
    let waiting = jobs::Entity::find()
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::Kind.eq(JobKind::Switch))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .order_by_asc(jobs::Column::RunAt)
        .all(&**tx)
        .await?;
    Ok(waiting.into_iter().filter(|job| job.payload.0["handler"] == SLEEP).collect())
}

async fn sleep_at(tx: &WriteTx, job: &jobs::Model, at_ms: i64) -> Result<()> {
    jobs::Entity::update_many()
        .col_expr(jobs::Column::RunAt, Expr::value(at_ms.min(job.run_at)))
        .filter(jobs::Column::Id.eq(&job.id))
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .exec(&**tx)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use podnest_actions::{LOCAL_SERVER, testing::Team};
    use podnest_db::{
        queue::{NewJob, enqueue},
        testing::both,
    };
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_version_that_goes_to_sleep_is_not_a_person_who_waits() {
        both(|db| async move {
            let (cx, _team) = Team::new(db).await;
            let add = async |handler: &str, run_at_ms: i64| {
                let job = NewJob {
                    kind: JobKind::Switch,
                    payload: json!({ "handler": handler, "deploy_id": "dep_1" }),
                    server_id: LOCAL_SERVER.into(),
                    group_key: Some(switch_group("svc_1")),
                    run_at_ms,
                };
                let tx = cx.db.begin_write().await.unwrap();
                enqueue(&tx, job).await.unwrap();
                tx.commit().await.unwrap();
            };
            let due = async || is_due(cx.db.read(), "svc_1", 10).await.unwrap();
            add(SLEEP, 5).await;
            assert!(!due().await);
            add("rollback", 20).await;
            assert!(!due().await, "it is for later");
            add("rollback", 5).await;
            assert!(due().await);
        })
        .await;
    }
}
