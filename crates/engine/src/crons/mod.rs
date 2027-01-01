//! Runs scheduled jobs at their time.
//!
//! `start_due` looks for jobs whose time has come, and saves a run for each. A run is a job in the
//! queue, so it survives a restart. How a run goes is in `run`, and the command itself in `place`, or in
//! `copy` for an app that only has such jobs.

mod alert;
pub(crate) mod copy;
pub(crate) mod output;
pub(crate) mod place;
mod run;

use podnest_actions::areas::crons::{OPEN, Owner, STOPPED, Schedule, enqueue, is_full};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{cron_runs, crons, jobs},
    kinds::{CronReason, CronState, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, QuerySelect, sea_query::Expr,
    },
};

use self::alert::News;
use crate::{Engine, work::Every};

/// A run that starts this much later is still on time, such as after an update of Podnest.
const ON_TIME_MS: i64 = 60_000;
/// How many runs of a job are kept.
const KEPT: u64 = 100;

inventory::submit! {
    Every { name: "crons", seconds: 5, run: |engine| Box::pin(async move {
        start_due(&engine).await
    }) }
}

/// Starts what is due, and says what was missed.
pub async fn start_due(engine: &Engine) -> Result<()> {
    end_lost(engine).await?;
    alert::forget(engine).await?;
    let due = crons::Entity::find()
        .filter(crons::Column::Enabled.eq(true))
        .filter(crons::Column::NextAt.lte(engine.cx.clock.now_ms()))
        .all(engine.cx.db.read())
        .await?;
    for cron in due {
        // One that does not work must not hold up the others.
        if let Err(error) = start(engine, &cron).await {
            tracing::error!("the scheduled job {}: {error}", cron.id);
        }
    }
    Ok(())
}

async fn start(engine: &Engine, cron: &crons::Model) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let now = engine.cx.clock.now_ms();
    // A person may have changed it since.
    let cron = crons::Entity::find_by_id(&cron.id).one(&*tx).await?;
    let Some(cron) = cron.filter(|cron| cron.enabled) else { return Ok(()) };
    let Some(due_at) = cron.next_at.filter(|at| *at <= now) else { return Ok(()) };
    let missed = now - due_at > ON_TIME_MS;
    match Owner::of(&*tx, &cron).await {
        // Its service is in the bin. That is no time that was missed.
        Err(Error::NotFound { .. }) => {}
        Err(error) => return Err(error),
        Ok(owner) => {
            let busy = is_full(&tx, &cron).await?;
            if missed && !cron.run_if_missed {
                let why = "It was skipped, because Podnest was not running at this time.";
                skip(&tx, &cron, due_at, now, why).await?;
                alert::tell(engine, &tx, &cron, &owner, News::Skipped(why)).await?;
            } else if missed && busy {
                // The one before was cut off by the same restart. It is cleared up first.
                return Ok(());
            } else if busy {
                let why = if cron.overlap {
                    "It was skipped, because too many runs before were not done yet."
                } else {
                    "It was skipped, because the run before was not done yet."
                };
                skip(&tx, &cron, due_at, now, why).await?;
                alert::tell(engine, &tx, &cron, &owner, News::Skipped(why)).await?;
            } else {
                let reason = if missed { CronReason::Missed } else { CronReason::Schedule };
                enqueue(&tx, &cron, &owner, reason, due_at, now).await?;
            }
        }
    }
    // From now on, so that several missed times are made up for only once.
    let next = Schedule::parse(&cron.schedule, &cron.time_zone)?.after(now);
    let mut cron = cron.into_active_model();
    cron.next_at = Set(next);
    cron.update(&*tx).await?;
    tx.commit().await
}

async fn skip(tx: &WriteTx, cron: &crons::Model, due_at: i64, now: i64, why: &str) -> Result<()> {
    cron_runs::Entity::insert(cron_runs::ActiveModel {
        id: Set(new_id("run")),
        cron_id: Set(cron.id.clone()),
        reason: Set(CronReason::Schedule),
        state: Set(CronState::Skipped),
        due_at: Set(due_at),
        finished_at: Set(Some(now)),
        message: Set(Some(why.to_owned())),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    remove_old(tx, &cron.id).await
}

/// Ends the runs whose job is over without having said so, such as one that was interrupted twice.
async fn end_lost(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let open = cron_runs::Entity::find().filter(cron_runs::Column::State.is_in(OPEN));
    for run in open.all(db).await? {
        let job = jobs::Entity::find_by_id(run.job_id.clone().unwrap_or_default()).one(db).await?;
        if job.is_some_and(|job| matches!(job.state, JobState::Waiting | JobState::Running)) {
            continue;
        }
        let message = "It was interrupted, so nobody knows how it ended.".to_owned();
        end(engine, &run, Ended { message: Some(message), ..Ended::failed() }).await?;
    }
    Ok(())
}

/// How a run ended.
struct Ended {
    state: CronState,
    exit_code: Option<i64>,
    message: Option<String>,
    /// Empty if nothing is known beyond what was saved while it ran.
    output: Option<String>,
}

impl Ended {
    fn failed() -> Self {
        Self { state: CronState::Failed, exit_code: None, message: None, output: None }
    }

    fn stopped(output: Option<String>) -> Self {
        let message = Some(STOPPED.to_owned());
        Self { state: CronState::Stopped, exit_code: None, message, output }
    }
}

/// Saves how a run ended, and tells the team. The first one to say so counts.
async fn end(engine: &Engine, run: &cron_runs::Model, ended: Ended) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let mut change = cron_runs::Entity::update_many();
    // Otherwise what was saved while it ran stays, such as after a restart.
    if let Some(output) = &ended.output {
        change = change.col_expr(cron_runs::Column::Output, Expr::value(output.clone()));
    }
    let first = change
        .col_expr(cron_runs::Column::State, Expr::value(ended.state))
        .col_expr(cron_runs::Column::ExitCode, Expr::value(ended.exit_code))
        .col_expr(cron_runs::Column::Message, Expr::value(ended.message.clone()))
        .col_expr(cron_runs::Column::FinishedAt, Expr::value(engine.cx.clock.now_ms()))
        .filter(cron_runs::Column::Id.eq(&run.id))
        .filter(cron_runs::Column::State.is_in(OPEN))
        .exec(&*tx)
        .await?;
    if first.rows_affected == 1 {
        alert::ended(engine, &tx, run, &ended).await?;
    }
    remove_old(&tx, &run.cron_id).await?;
    tx.commit().await
}

/// A job that runs every minute must not fill the database.
async fn remove_old(tx: &WriteTx, cron_id: &str) -> Result<()> {
    let old = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.eq(cron_id))
        .order_by_desc(cron_runs::Column::Id)
        .offset(KEPT)
        .limit(1000)
        .all(&**tx)
        .await?;
    let old: Vec<_> = old.into_iter().filter(|run| !OPEN.contains(&run.state)).collect();
    if old.is_empty() {
        return Ok(());
    }
    jobs::Entity::delete_many()
        .filter(jobs::Column::Id.is_in(old.iter().filter_map(|run| run.job_id.as_deref())))
        .filter(jobs::Column::State.is_not_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    cron_runs::Entity::delete_many()
        .filter(cron_runs::Column::Id.is_in(old.iter().map(|run| run.id.as_str())))
        .exec(&**tx)
        .await?;
    Ok(())
}
