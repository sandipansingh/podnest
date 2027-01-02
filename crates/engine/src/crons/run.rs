//! One run, from its place in the queue to its end.

use std::{pin::pin, time::Duration};

use podnest_actions::areas::crons::{OPEN, Owner, RUN};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{cron_runs, crons},
    kinds::{CronReason, CronState},
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, sea_query::Expr},
};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, MissedTickBehavior, interval, sleep},
};
use tokio_util::sync::CancellationToken;

use super::{Ended, ON_TIME_MS, copy, end, output::Output, place::Place};
use crate::{Engine, work::Handler};

const LOOK_EVERY: Duration = Duration::from_secs(5);
/// Each look on a server itself starts a container with full rights.
const LOOK_EVERY_ON_SERVER: Duration = Duration::from_secs(30);
/// How soon a run ends after somebody asked for it.
const LOOK_FOR_STOP: Duration = Duration::from_secs(1);
/// What a command writes is saved this often at first, because somebody may watch, and later less.
pub(super) const SAVE_EVERY: Duration = Duration::from_secs(2);
pub(super) const SAVE_LATER: Duration = Duration::from_secs(10);
pub(super) const AT_FIRST: Duration = Duration::from_secs(5 * 60);
/// After a restart of the server, an app needs a moment to be there again.
const APP_COMES_BACK: Duration = Duration::from_secs(120);

inventory::submit! {
    Handler {
        kind: JobKind::Cron,
        name: RUN,
        run: |engine, job, stop| Box::pin(async move { run(&engine, &job, &stop).await }),
    }
}

async fn run(engine: &Engine, job: &Job, stop: &CancellationToken) -> Result<()> {
    let db = engine.cx.db.read();
    let id = job.payload["run_id"].as_str().unwrap_or_default();
    let Some(run) = cron_runs::Entity::find_by_id(id).one(db).await? else { return Ok(()) };
    let Some(cron) = crons::Entity::find_by_id(&run.cron_id).one(db).await? else { return Ok(()) };
    if !OPEN.contains(&run.state) {
        return Ok(());
    }
    let result = async {
        let owner = Owner::of(db, &cron).await?;
        let copy = match &owner {
            Owner::Service(found) if copy::is_for(engine, &cron, found, &run).await? => Some(found),
            _ => None,
        };
        if let Some(found) = copy.filter(|_| run.started_at.is_some()) {
            return copy::run(engine, &cron, found, &run, stop).await;
        }
        if run.started_at.is_some() {
            return after_restart(engine, &cron, &owner, &run, stop).await;
        }
        let late = engine.cx.clock.now_ms() - run.due_at > ON_TIME_MS;
        if late && run.reason == CronReason::Schedule && !cron.run_if_missed {
            let message = "It was skipped, because Podnest could not start it in time.".into();
            return Ok(Some(Ended {
                state: CronState::Skipped,
                message: Some(message),
                ..Ended::failed()
            }));
        }
        match copy {
            Some(found) => copy::run(engine, &cron, found, &run, stop).await,
            None => first_time(engine, &cron, &owner, &run, stop).await,
        }
    }
    .await;
    match result {
        Ok(Some(ended)) => end(engine, &run, ended).await,
        Ok(None) => Ok(()),
        Err(error) => {
            if let Error::Internal(cause) = &error {
                tracing::error!("the run {id} of a scheduled job: {cause:#}");
            }
            let message = Some(error.public_message());
            end(engine, &run, Ended { message, ..Ended::failed() }).await
        }
    }
}

/// Written down before the command starts, so that it never starts a second time.
async fn begin(engine: &Engine, run: &cron_runs::Model) -> Result<bool> {
    let tx = engine.cx.db.begin_write().await?;
    let begun = cron_runs::Entity::update_many()
        .col_expr(cron_runs::Column::State, Expr::value(CronState::Running))
        .col_expr(cron_runs::Column::StartedAt, Expr::value(engine.cx.clock.now_ms()))
        .filter(cron_runs::Column::Id.eq(&run.id))
        .filter(cron_runs::Column::State.eq(CronState::Waiting))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    Ok(begun.rows_affected == 1)
}

/// Saves what a command wrote so far.
pub(super) async fn save(engine: &Engine, run: &cron_runs::Model, text: String) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    cron_runs::Entity::update_many()
        .col_expr(cron_runs::Column::Output, Expr::value(text))
        .filter(cron_runs::Column::Id.eq(&run.id))
        .filter(cron_runs::Column::State.is_in(OPEN))
        .exec(&*tx)
        .await?;
    tx.commit().await
}

/// A person who asks for a run gets the answer at once. Otherwise it waits for an app that was live.
async fn find(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run: &cron_runs::Model,
) -> Result<Place> {
    let live = matches!(owner, Owner::Service(found) if found.service.live_deploy_id.is_some());
    let start = Instant::now();
    loop {
        match Place::find(engine, owner, cron).await {
            Err(_)
                if live && run.reason != CronReason::Manual && start.elapsed() < APP_COMES_BACK =>
            {
                sleep(LOOK_EVERY).await;
            }
            place => return place,
        }
    }
}

/// `None` when somebody else decides how it ended.
async fn first_time(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run: &cron_runs::Model,
    stop: &CancellationToken,
) -> Result<Option<Ended>> {
    let place = tokio::select! {
        place = find(engine, cron, owner, run) => place?,
        () = stop.cancelled() => return Ok(None),
    };
    let hidden = place.secrets().await?;
    if !begin(engine, run).await? {
        return Ok(None);
    }
    let mut output = Output::new(&run.id);
    let limit = limit_of(cron);
    let mut reader = place.start(&run.id, &cron.command).await?;
    let mut buffer = vec![0; 16 * 1024];
    let mut too_late = pin!(sleep(limit));
    // Not at once, because a command that is just starting would not be found.
    let mut asked = pin!(async {
        sleep(LOOK_FOR_STOP).await;
        asked_to_stop(engine, run).await;
    });
    let (begun, mut saved) = (Instant::now(), Instant::now());
    let mut look = interval(SAVE_EVERY);
    look.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let code = loop {
        tokio::select! {
            count = reader.read(&mut buffer) => match count {
                Ok(0) => break None,
                Ok(count) => {
                    if let Some(code) = output.push(&buffer[..count]) {
                        break Some(code);
                    }
                }
                Err(error) => {
                    tracing::warn!("the output of the run {} broke off: {error}", run.id);
                    break None;
                }
            },
            _ = look.tick() => {
                let every = if begun.elapsed() < AT_FIRST { SAVE_EVERY } else { SAVE_LATER };
                // A short command writes only once, at its end.
                if saved.elapsed() >= every && let Some(text) = output.so_far(&hidden) {
                    // It is only for who watches. The whole of it is saved at the end.
                    if let Err(error) = save(engine, run, text).await {
                        tracing::warn!("saving what the run {} wrote: {error}", run.id);
                    }
                    saved = Instant::now();
                }
            }
            () = stop.cancelled() => return canceled(engine, &place, run).await,
            () = &mut asked => {
                place.stop(&run.id).await?;
                return Ok(Some(Ended::stopped(Some(output.finish(&hidden)))));
            }
            () = &mut too_late => {
                place.stop(&run.id).await?;
                let output = Some(output.finish(&hidden));
                return Ok(Some(Ended { message: Some(too_long(cron)), output, ..Ended::failed() }));
            }
        }
    };
    let output = Some(output.finish(&hidden));
    if code.is_some() {
        // What it left in the background would run beside the next one, and nobody could stop it.
        if let Err(error) = place.stop(&run.id).await {
            tracing::warn!("what the run {} left behind could not be stopped: {error}", run.id);
        }
    }
    Ok(Some(match code {
        Some(0) => Ended { state: CronState::Done, exit_code: Some(0), message: None, output },
        Some(code) => {
            let message = Some(format!("The command ended with code {code}."));
            Ended { exit_code: Some(code), message, output, ..Ended::failed() }
        }
        None => {
            // Only the connection may be gone, and the command must not run beside the next one.
            let message = match wait(engine, cron, owner, run, limit, stop).await? {
                None => return Ok(None),
                Some(Left::Stopped) => return Ok(Some(Ended::stopped(output))),
                Some(Left::TooLong) => too_long(cron),
                Some(Left::Gone) => {
                    "The command was cut off. This happens when its container stops, such as for a \
                 new deploy."
                        .to_owned()
                }
            };
            Ended { message: Some(message), output, ..Ended::failed() }
        }
    }))
}

/// The command is never started again, because nobody knows how far it came. It may even still go
/// on, because an app does not stop when Podnest does. Then the next run has to wait for it.
async fn after_restart(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run: &cron_runs::Model,
    stop: &CancellationToken,
) -> Result<Option<Ended>> {
    let since = engine.cx.clock.now_ms() - run.started_at.unwrap_or_default();
    let left = limit_of(cron).saturating_sub(Duration::from_millis(since.max(0) as u64));
    let message = match wait(engine, cron, owner, run, left, stop).await? {
        None => return Ok(None),
        Some(Left::Stopped) => return Ok(Some(Ended::stopped(None))),
        Some(Left::TooLong) => too_long(cron),
        Some(Left::Gone) => {
            "Podnest or the server restarted while it ran, so nobody knows how it ended.".to_owned()
        }
    };
    Ok(Some(Ended { message: Some(message), ..Ended::failed() }))
}

/// Why nothing of a run is left.
enum Left {
    Gone,
    TooLong,
    /// Somebody asked for it.
    Stopped,
}

/// Waits until nothing of a run is left. `None` when somebody else decides about it now.
async fn wait(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run: &cron_runs::Model,
    limit: Duration,
    stop: &CancellationToken,
) -> Result<Option<Left>> {
    let every = match owner {
        Owner::Service(_) => LOOK_EVERY,
        Owner::Server { .. } => LOOK_EVERY_ON_SERVER,
    };
    let look = async {
        loop {
            match goes_on(engine, cron, owner, &run.id).await {
                Ok(None) => return,
                Ok(Some(_)) => {}
                Err(error) => tracing::warn!("looking for the scheduled job {}: {error}", cron.id),
            }
            sleep(every).await;
        }
    };
    tokio::select! {
        biased;
        () = look => Ok(Some(match is_stopping(engine, run).await? {
            true => Left::Stopped,
            false => Left::Gone,
        })),
        () = stop.cancelled() => {
            if let Some(place) = goes_on(engine, cron, owner, &run.id).await? {
                canceled(engine, &place, run).await?;
            }
            Ok(None)
        }
        () = asked_to_stop(engine, run) => {
            stop_all(engine, cron, owner, run).await?;
            Ok(Some(Left::Stopped))
        }
        () = sleep(limit) => {
            stop_all(engine, cron, owner, run).await?;
            Ok(Some(Left::TooLong))
        }
    }
}

async fn stop_all(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run: &cron_runs::Model,
) -> Result<()> {
    match goes_on(engine, cron, owner, &run.id).await? {
        Some(place) => place.stop(&run.id).await,
        None => Ok(()),
    }
}

/// Comes back once somebody asked for the end of a run.
async fn asked_to_stop(engine: &Engine, run: &cron_runs::Model) {
    loop {
        match is_stopping(engine, run).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => tracing::warn!("looking whether the run {} should stop: {error}", run.id),
        }
        sleep(LOOK_FOR_STOP).await;
    }
}

pub(super) async fn is_stopping(engine: &Engine, run: &cron_runs::Model) -> Result<bool> {
    Ok(state_of(engine, &run.id).await? == Some(CronState::Stopping))
}

/// Without its output, because this is asked every second. `None` if nobody knows this run.
pub(super) async fn state_of(engine: &Engine, run_id: &str) -> Result<Option<CronState>> {
    let state = cron_runs::Entity::find_by_id(run_id)
        .select_only()
        .column(cron_runs::Column::State)
        .into_tuple();
    Ok(state.one(engine.cx.db.read()).await?)
}

async fn goes_on(
    engine: &Engine,
    cron: &crons::Model,
    owner: &Owner,
    run_id: &str,
) -> Result<Option<Place>> {
    for place in Place::all(engine, owner, cron).await? {
        if place.goes_on(run_id).await? {
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// A deleted job takes its command with it. Otherwise another worker has the job, and the command
/// is theirs.
async fn canceled(engine: &Engine, place: &Place, run: &cron_runs::Model) -> Result<Option<Ended>> {
    let there = cron_runs::Entity::find_by_id(&run.id).one(engine.cx.db.read()).await?;
    if there.is_none() {
        place.stop(&run.id).await?;
    }
    Ok(None)
}

pub(super) fn limit_of(cron: &crons::Model) -> Duration {
    Duration::from_secs(cron.limit_minutes.max(0) as u64 * 60)
}

pub(super) fn too_long(cron: &crons::Model) -> String {
    let unit = if cron.limit_minutes == 1 { "minute" } else { "minutes" };
    format!("It was stopped, because it took longer than {} {unit}.", cron.limit_minutes)
}
