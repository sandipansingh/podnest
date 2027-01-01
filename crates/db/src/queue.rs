//! The job queue. Jobs are rows in the `jobs` table, so they survive a restart or a crash.
//!
//! A worker claims a job, sends a heartbeat every 10 seconds while it works, and finishes it. A job
//! without a heartbeat for 30 seconds was interrupted: `recover` lets it run once more, and gives
//! up the second time, so a job that crashes the server cannot do that forever.

use std::time::Duration;

use podnest_core::{Clock, Result, new_id};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait, Select, sea_query::Expr,
};
use serde_json::Value;

pub use crate::kinds::JobKind;
use crate::{Db, WriteTx, entities::jobs, kinds::JobState, values::Json};

pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);
const INTERRUPTED_AFTER: Duration = Duration::from_secs(30);
const MAX_TRIES: i64 = 2;

#[derive(Clone, Debug)]
pub struct NewJob {
    pub kind: JobKind,
    /// Never put a secret here. Pass the ID of the row that holds it.
    pub payload: Value,
    pub server_id: String,
    /// Jobs with the same key run one after the other, such as the deploys of one service.
    pub group_key: Option<String>,
    pub run_at_ms: i64,
}

/// A claimed job.
#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub kind: JobKind,
    pub payload: Value,
    pub server_id: String,
    pub group_key: Option<String>,
    /// 1 the first time.
    pub tries: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovered {
    /// Interrupted once: they wait to run again.
    pub again: Vec<String>,
    /// Interrupted twice: they failed.
    pub gave_up: Vec<String>,
}

/// What [`claim_beside`] looks past.
#[derive(Clone, Debug, Default)]
pub struct Beside {
    /// The IDs of running jobs that do not count for `at_once`, because they only wait.
    pub not_counted: Vec<String>,
    /// No job of these groups is taken now.
    pub held_groups: Vec<String>,
}

/// Saves a job together with the change that needs it. Wake `engine` after the commit.
pub async fn enqueue(tx: &WriteTx, job: NewJob) -> Result<String> {
    let id = new_id("job");
    jobs::Entity::insert(jobs::ActiveModel {
        id: Set(id.clone()),
        kind: Set(job.kind),
        payload: Set(Json(job.payload)),
        server_id: Set(job.server_id),
        group_key: Set(job.group_key),
        state: Set(JobState::Waiting),
        run_at: Set(job.run_at_ms),
        ..Default::default()
    })
    .exec(&**tx)
    .await?;
    Ok(id)
}

/// Takes the oldest job of one kind that is due, if fewer than `at_once` of them run on this server.
pub async fn claim(
    db: &Db,
    clock: &dyn Clock,
    worker: &str,
    server_id: &str,
    kind: JobKind,
    at_once: u32,
) -> Result<Option<Job>> {
    claim_beside(db, clock, worker, server_id, kind, at_once, &Beside::default()).await
}

/// Like [`claim`], but some running jobs do not count, and some groups are held back.
pub async fn claim_beside(
    db: &Db,
    clock: &dyn Clock,
    worker: &str,
    server_id: &str,
    kind: JobKind,
    at_once: u32,
    beside: &Beside,
) -> Result<Option<Job>> {
    let now = clock.now_ms();
    let next = || next(server_id, kind, now, &beside.held_groups);
    // Workers ask every few seconds. Looking first keeps an idle server from taking the write lock.
    if next().one(db.read()).await?.is_none() {
        return Ok(None);
    }
    let tx = db.begin_write().await?;
    let running = jobs::Entity::find()
        .filter(jobs::Column::State.eq(JobState::Running))
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::Kind.eq(kind))
        .filter(jobs::Column::Id.is_not_in(&beside.not_counted))
        .count(&*tx)
        .await?;
    if running >= u64::from(at_once) {
        return Ok(None);
    }
    let Some(job) = next().one(&*tx).await? else { return Ok(None) };
    let tries = job.tries + 1;
    let mut job = job.into_active_model();
    job.state = Set(JobState::Running);
    job.tries = Set(tries);
    job.worker = Set(Some(worker.to_owned()));
    job.claimed_at = Set(Some(now));
    job.heartbeat_at = Set(Some(now));
    let job = job.update(&*tx).await?;
    tx.commit().await?;
    Ok(Some(Job {
        id: job.id,
        kind: job.kind,
        payload: job.payload.0,
        server_id: job.server_id,
        group_key: job.group_key,
        tries: job.tries,
    }))
}

fn next(server_id: &str, kind: JobKind, now: i64, held: &[String]) -> Select<jobs::Entity> {
    let busy_groups = jobs::Entity::find()
        .select_only()
        .column(jobs::Column::GroupKey)
        .filter(jobs::Column::State.eq(JobState::Running))
        .filter(jobs::Column::GroupKey.is_not_null())
        .into_query();
    jobs::Entity::find()
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .filter(jobs::Column::RunAt.lte(now))
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::Kind.eq(kind))
        .filter(
            Condition::any().add(jobs::Column::GroupKey.is_null()).add(
                Condition::all()
                    .add(jobs::Column::GroupKey.not_in_subquery(busy_groups))
                    .add(jobs::Column::GroupKey.is_not_in(held)),
            ),
        )
        .order_by_asc(jobs::Column::RunAt)
        .order_by_asc(jobs::Column::Id)
}

/// Says that the job is still being worked on. If this returns `false`, the job was canceled or
/// claimed again: stop right away and change nothing. `tries` is the one of the claimed job, because
/// the same worker may have claimed it again.
pub async fn heartbeat(
    db: &Db,
    clock: &dyn Clock,
    job_id: &str,
    worker: &str,
    tries: i64,
) -> Result<bool> {
    let tx = db.begin_write().await?;
    let result = jobs::Entity::update_many()
        .col_expr(jobs::Column::HeartbeatAt, Expr::value(clock.now_ms()))
        .filter(jobs::Column::Id.eq(job_id))
        .filter(jobs::Column::Worker.eq(worker))
        .filter(jobs::Column::Tries.eq(tries))
        .filter(jobs::Column::State.eq(JobState::Running))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    Ok(result.rows_affected == 1)
}

/// Ends a running job. `error` is the reason if it failed. It is not run again.
///
/// Returns `false` and changes nothing if the job was canceled or claimed again.
pub async fn finish(
    db: &Db,
    clock: &dyn Clock,
    job_id: &str,
    worker: &str,
    tries: i64,
    error: Option<String>,
) -> Result<bool> {
    let tx = db.begin_write().await?;
    let running = jobs::Entity::find_by_id(job_id)
        .filter(jobs::Column::Worker.eq(worker))
        .filter(jobs::Column::Tries.eq(tries))
        .filter(jobs::Column::State.eq(JobState::Running))
        .one(&*tx)
        .await?;
    let Some(job) = running else { return Ok(false) };
    end(&tx, clock, job, error).await?;
    tx.commit().await?;
    Ok(true)
}

/// Lets a running job wait again until `run_at_ms`, for one that cannot do its work yet. Its handler
/// calls this last and then ends well. Interrupted after that, it does not run again.
///
/// Returns `false` and changes nothing if the job was canceled or claimed again.
pub async fn postpone(db: &Db, job: &Job, worker: &str, run_at_ms: i64) -> Result<bool> {
    let tx = db.begin_write().await?;
    let result = jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Waiting))
        .col_expr(jobs::Column::RunAt, Expr::value(run_at_ms))
        .filter(jobs::Column::Id.eq(&job.id))
        .filter(jobs::Column::Worker.eq(worker))
        .filter(jobs::Column::Tries.eq(job.tries))
        .filter(jobs::Column::State.eq(JobState::Running))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    Ok(result.rows_affected == 1)
}

async fn end(
    tx: &WriteTx,
    clock: &dyn Clock,
    job: jobs::Model,
    error: Option<String>,
) -> Result<()> {
    let mut job = job.into_active_model();
    job.state = Set(if error.is_some() { JobState::Failed } else { JobState::Done });
    job.finished_at = Set(Some(clock.now_ms()));
    job.error = Set(error);
    job.update(&**tx).await?;
    Ok(())
}

/// Cancels the jobs of a group that have not started, and returns their IDs.
pub async fn cancel_waiting(tx: &WriteTx, group_key: &str) -> Result<Vec<String>> {
    let waiting = Condition::all()
        .add(jobs::Column::GroupKey.eq(group_key))
        .add(jobs::Column::State.eq(JobState::Waiting));
    let ids = jobs::Entity::find()
        .select_only()
        .column(jobs::Column::Id)
        .filter(waiting.clone())
        .order_by_asc(jobs::Column::Id)
        .into_tuple()
        .all(&**tx)
        .await?;
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(waiting)
        .exec(&**tx)
        .await?;
    Ok(ids)
}

/// Finds the jobs of a server that were interrupted. `engine` calls this on start and regularly.
pub async fn recover(db: &Db, clock: &dyn Clock, server_id: &str) -> Result<Recovered> {
    let limit = clock.now_ms() - INTERRUPTED_AFTER.as_millis() as i64;
    let interrupted = jobs::Entity::find()
        .filter(jobs::Column::State.eq(JobState::Running))
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::HeartbeatAt.lt(limit))
        .order_by_asc(jobs::Column::Id);
    let mut recovered = Recovered::default();
    if interrupted.clone().one(db.read()).await?.is_none() {
        return Ok(recovered);
    }
    let tx = db.begin_write().await?;
    for job in interrupted.all(&*tx).await? {
        if job.tries >= MAX_TRIES {
            recovered.gave_up.push(job.id.clone());
            let reason = format!("It was interrupted {} times, so it was stopped.", job.tries);
            end(&tx, clock, job, Some(reason)).await?;
        } else {
            recovered.again.push(job.id.clone());
            let mut job = job.into_active_model();
            job.state = Set(JobState::Waiting);
            job.worker = Set(None);
            job.update(&*tx).await?;
        }
    }
    tx.commit().await?;
    Ok(recovered)
}
