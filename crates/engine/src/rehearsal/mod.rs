//! Tries the command before going live, such as a migration, on a copy of the database first.
//!
//! The newest backup is loaded into a container without a network, as for a check of the backup. The
//! command runs in a second container that shares this empty network, so it finds the copy at
//! 127.0.0.1 and can reach nothing else: not the real database, not the other services and not the
//! internet. Both are removed afterwards. If engine ends in the middle, the next try or the minute
//! check of old copies in `backups::verify` removes them.
//!
//! The command gets none of the app's folders, because those are the real ones.

mod env;

use std::{sync::Arc, time::Duration};

use podnest_actions::areas::{
    backups::Mark,
    databases::connection,
    deploys::{RUNNING, open_env},
    previews::newest_backup,
    rehearsal::{
        KINDS, REHEARSE, Rehearsal, RehearsalJob, RehearsalState, end, forget, is_on, last,
        open_job, rehearse_later,
    },
    services::{AppSettings, Found},
};
use podnest_core::{ContainerSpec, Error, Extras, OrInternal, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::JobState,
    queue::{Job, JobKind},
    sea_orm::EntityTrait,
};
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use self::env::{Real, lead_to_copy};
use crate::{
    Engine,
    backups::{Backups, Source},
    databases::Databases,
    deploy::{self, LONGEST, log::Writer, stopped},
    hide::Hidden,
    host::{CHECK, ContainerState, Host, logs::newest_lines},
    work::Handler,
};

const LOOK_EVERY: Duration = Duration::from_millis(500);
/// A server checks one backup at a time, for all teams, and this work stands in the same line. So
/// the copy and the command together get no more time than the real command, which is `LONGEST`, and
/// a deploy whose turn does not come gives up after this.
const TURN: Duration = Duration::from_secs(30 * 60);
/// How long the parts may take to end by themselves after that.
const LET_GO: Duration = Duration::from_secs(60);
/// Docker or the way to the server may be gone for a moment.
const NO_ANSWER: Duration = Duration::from_secs(60);
const LAST_LINES: usize = 10;
const LONGEST_LINE: usize = 500;
/// Left to the sites that run on the server.
const MEMORY_KEPT_MB: u64 = 256;
/// With less than this, most commands would fail on the copy and not on the real database.
const LEAST_MEMORY_MB: u64 = 256;

inventory::submit! {
    Handler {
        kind: JobKind::Verify,
        name: REHEARSE,
        run: |engine, job, stop| Box::pin(async move { run(&engine, &job, &stop, LONGEST).await }),
    }
}

/// The container of the command that uses this copy.
pub(crate) fn name(trial: &str) -> String {
    format!("check-{trial}-command")
}

/// Call this right before the command of a deploy runs. If the app wants it, this waits until the
/// command was tried on a copy, and fails unless it worked there.
pub(crate) async fn before(
    engine: &Engine,
    found: &Found,
    deploy_id: &str,
    log: &Writer,
    stop: &CancellationToken,
) -> Result<()> {
    let (db, service_id) = (engine.cx.db.read(), &found.service.id);
    if !is_on(db, service_id).await? {
        return Ok(());
    }
    // It knows by now which database the app uses.
    let row = deploy::find(engine, deploy_id).await?;
    // A try before a crash of engine may have begun it, or even ended it.
    let begun = last(db, service_id).await?.is_some_and(|last| last.deploy_id == row.id);
    if !begun {
        let (database, wanted) = plan(engine, found, &row).await.map_err(|error| match error {
            Error::Internal(_) => error,
            error => not_tried(&error.public_message()),
        })?;
        log.say(&format!(
            "Trying the command before going live on a copy of {} first",
            wanted.database
        ))
        .await;
        rehearse_later(&engine.cx, service_id, &database.server_id, &wanted).await?;
    }
    // Other deploys may use its place meanwhile.
    let done = engine.checking.during(&row.id, wait(engine, service_id, &row.id, stop)).await?;
    let reason = done.reason.unwrap_or_default();
    match done.state {
        RehearsalState::Passed => {
            let took = took(done.took_ms.unwrap_or_default());
            log.say(&format!("It worked on a copy of {}. It took {took} there", done.database))
                .await;
            Ok(())
        }
        RehearsalState::Failed => Err(Error::conflict(reason)),
        RehearsalState::Impossible | RehearsalState::Waiting => Err(not_tried(&reason)),
    }
}

/// Waits until the job has ended.
async fn wait(
    engine: &Engine,
    service_id: &str,
    deploy_id: &str,
    stop: &CancellationToken,
) -> Result<Rehearsal> {
    let db = engine.cx.db.read();
    let turn = i64::try_from(TURN.as_millis()).unwrap_or(i64::MAX);
    let mut waits_since = None;
    loop {
        // Asked first, or it could end in between.
        let job = open_job(db, service_id).await?;
        let now = last(db, service_id).await?.filter(|last| last.deploy_id == deploy_id);
        match (now, job) {
            (Some(done), _) if done.state != RehearsalState::Waiting => return Ok(done),
            (Some(_), Some(JobState::Waiting)) => {
                let now = engine.cx.clock.now_ms();
                if now - *waits_since.get_or_insert(now) > turn {
                    forget(&engine.cx, service_id, deploy_id).await?;
                    return Err(not_tried(
                        "Its turn did not come within 30 minutes, because the server was busy with \
                         other backups. Deploy again later.",
                    ));
                }
            }
            (Some(_), Some(_)) => waits_since = None,
            _ => return Err(not_tried("It was interrupted. Deploy again.")),
        }
        tokio::select! {
            () = sleep(LOOK_EVERY) => {}
            () = stop.cancelled() => {
                // The job sees by itself that the deploy is over.
                forget(&engine.cx, service_id, deploy_id).await?;
                return Err(stopped());
            }
        }
    }
}

fn not_tried(reason: &str) -> Error {
    Error::conflict(format!(
        "The command before going live could not be tried on a copy of the database, so it did not \
         run. {reason} The settings of the app say whether it is tried first."
    ))
}

/// Which copy is needed. An error says why there can be none.
async fn plan(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<(services::Model, Rehearsal)> {
    let db = engine.cx.db.read();
    let mark = row.schema_before.as_deref().and_then(Mark::read).ok_or_else(|| {
        Error::conflict(
            "Podnest does not know which database the app uses. It must be one that Podnest runs in \
             the same environment, and an env var of the app must hold its address.",
        )
    })?;
    let gone = || Error::conflict("The database of the app was removed.");
    let database = services::Entity::find_by_id(&mark.database).one(db).await?;
    let database = database.filter(|row| row.deleted_at.is_none()).ok_or_else(gone)?;
    let (_, place) = connection(db, &database.id).await.map_err(|_| gone())?;
    let name = &database.name;
    if !KINDS.contains(&&*place.engine) {
        return Err(Error::conflict(format!(
            "{name} is not a PostgreSQL, MySQL or MariaDB database, and this is only ready for those."
        )));
    }
    if database.server_id != found.service.server_id {
        return Err(Error::conflict(format!("The app and {name} are on different servers.")));
    }
    let backup = newest_backup(db, &database.id).await?.ok_or_else(|| {
        Error::conflict(format!("{name} has no good backup yet. Make one, then deploy again."))
    })?;
    let rehearsal = Rehearsal {
        deploy_id: row.id.clone(),
        deploy_number: row.number,
        database_id: database.id.clone(),
        database: name.clone(),
        backup_id: backup.id,
        state: RehearsalState::Waiting,
        took_ms: None,
        reason: None,
    };
    Ok((database, rehearsal))
}

/// How the command ended on the copy.
enum Ended {
    Well { took_ms: i64 },
    Badly { took_ms: i64, reason: String },
}

/// `longest` is the limit for all of the work.
async fn run(
    engine: &Arc<Engine>,
    job: &Job,
    stop: &CancellationToken,
    longest: Duration,
) -> Result<()> {
    let job: RehearsalJob = serde_json::from_value(job.payload.clone()).internal()?;
    let now = last(engine.cx.db.read(), &job.service_id).await?;
    let now = now.filter(|now| now.deploy_id == job.deploy_id);
    let Some(now) = now.filter(|now| now.state == RehearsalState::Waiting) else {
        return Ok(());
    };
    let limit = stop.child_token();
    let work = async {
        let backups = Backups::new(engine);
        let tried = backups.on_a_copy(&now.backup_id, &job.trial, &limit, |copy| {
            let (job, now) = (&job, &now);
            async move { Ok(on_copy(engine, job, now, &copy).await) }
        });
        match tried.await {
            Ok(ended) => ended,
            Err(error @ Error::Internal(_)) => Err(error),
            // What a database says can repeat a row of the real data, so it is not shown.
            Err(_) => Err(Error::conflict(
                "The newest backup of the database could not be loaded into a copy, or the server \
                 has too little free disk space or memory for it. Check the backup on the page of \
                 the database.",
            )),
        }
    };
    let mut work = Box::pin(work);
    let mut over = false;
    let result = tokio::select! {
        result = &mut work => result,
        () = sleep(longest) => {
            // It removes the containers itself. If it cannot, the next look at old checks does.
            limit.cancel();
            timeout(LET_GO, &mut work).await.ok();
            Err(Error::conflict("It took longer than an hour, so it was stopped."))
        }
        () = deploy_ends(engine, &now.deploy_id) => {
            over = true;
            limit.cancel();
            timeout(LET_GO, &mut work).await.ok();
            Ok(Ended::Well { took_ms: 0 })
        }
    };
    drop(work);
    if over || stop.is_cancelled() {
        // Nobody waits for it, or it runs again after a restart.
        return Ok(());
    }
    let mut done = now;
    (done.state, done.took_ms, done.reason) = match &result {
        Ok(Ended::Well { took_ms }) => (RehearsalState::Passed, Some(*took_ms), None),
        Ok(Ended::Badly { took_ms, reason }) => {
            (RehearsalState::Failed, Some(*took_ms), Some(reason.clone()))
        }
        Err(error) => (RehearsalState::Impossible, None, Some(error.public_message())),
    };
    end(&engine.cx, &job.service_id, &done).await?;
    match result {
        Err(error @ Error::Internal(_)) => Err(error),
        _ => Ok(()),
    }
}

async fn deploy_ends(engine: &Engine, deploy_id: &str) {
    loop {
        sleep(LOOK_EVERY).await;
        // The tables may be busy for a moment.
        if deploy::find(engine, deploy_id).await.is_ok_and(|row| !RUNNING.contains(&row.state)) {
            return;
        }
    }
}

/// Runs the command of this deploy beside the copy. Whoever made the copy removes both.
async fn on_copy(
    engine: &Engine,
    job: &RehearsalJob,
    now: &Rehearsal,
    copy: &Source,
) -> Result<Ended> {
    let row = deploy::find(engine, &job.deploy_id).await?;
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    let command = AppSettings::read(&row.settings.0)?.before_live_command;
    let command = command.ok_or_else(|| Error::conflict("The app has no such command."))?;
    let app = deploy::spec(engine, &found, &row).await?;
    let has_folders = !app.mounts.is_empty() || !app.extras.parts.is_empty();

    let host = &*copy.host;
    let databases =
        Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), copy.host.clone());
    let real = databases.open(&now.database_id).await?;
    let mut env = app.env;
    let of_copy = Real {
        id: &now.database_id,
        name: &real.spec.name,
        port: real.engine.port(),
        username: &real.spec.username,
        database: &real.spec.database,
    };
    lead_to_copy(&mut env, &open_env(&engine.cx, &row)?, &of_copy)?;

    let usage = host.server_usage().await?;
    let free = usage.memory_total_bytes.saturating_sub(usage.memory_used_bytes) / (1024 * 1024);
    let Some(memory_mb) = memory_for(app.memory_mb, free) else {
        return Err(Error::conflict("The server has too little free memory for it now."));
    };
    let hidden = Hidden::new(env.values().cloned());
    // Like the copy, it counts in no limit of a team: a server has only one of them at a time.
    let spec = ContainerSpec {
        name: name(&job.trial),
        image: app.image,
        env,
        entrypoint: Some(vec!["/bin/sh".into(), "-c".into()]),
        command: Some(vec![command]),
        environment_id: app.environment_id,
        offline: true,
        memory_mb,
        cpu_milli: app.cpu_milli,
        labels: [(CHECK.to_owned(), job.trial.clone())].into(),
        // Names and settings of a network belong to the copy, and folders would be the real ones.
        extras: Extras {
            user: app.extras.user,
            working_dir: app.extras.working_dir,
            tmpfs: app.extras.tmpfs,
            shm_bytes: app.extras.shm_bytes,
            ulimits: app.extras.ulimits,
            drop_rights: app.extras.drop_rights,
            keep_rights: app.extras.keep_rights,
            init: app.extras.init,
            read_only: app.extras.read_only,
            ..Default::default()
        },
        ..Default::default()
    };
    let start = Instant::now();
    host.start_beside(&spec, &copy.database.spec.name).await?;
    let state = wait_for(host, &spec.name).await?;
    let took_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
    if state.exit_code == Some(0) {
        return Ok(Ended::Well { took_ms });
    }
    if state.perhaps_out_of_memory() && memory_mb < app.memory_mb {
        // That says nothing about the real one, which may use more.
        return Err(Error::conflict(format!(
            "The server had only {memory_mb} MB of free memory for it, and it needed more."
        )));
    }
    let mut reason = format!(
        "The command before going live failed after {} on a copy of {}",
        took(took_ms),
        now.database
    );
    if let Some(code) = state.exit_code {
        reason.push_str(&format!(", with exit code {code}"));
    }
    reason.push_str(
        ". The real database was not touched, and the old version stays. On the copy, the command \
         reaches only this database, no other service and not the internet.",
    );
    if has_folders {
        reason.push_str(" It also does not get the files and folders of the app.");
    }
    let lines = newest_lines(host, &spec.name, LAST_LINES).await;
    if !lines.is_empty() {
        reason.push_str(" Its last lines:");
        for line in lines {
            reason.push('\n');
            // Hidden before it is cut, or a part of a secret could be left.
            reason.extend(hidden.hide(&line.text).chars().take(LONGEST_LINE));
        }
    }
    Ok(Ended::Badly { took_ms, reason })
}

/// What the command may use on the copy, so that no running app has to make room for it. `None` if
/// that is too little.
fn memory_for(app_mb: u64, free_mb: u64) -> Option<u64> {
    let left = free_mb.saturating_sub(MEMORY_KEPT_MB);
    (left >= app_mb.min(LEAST_MEMORY_MB)).then(|| app_mb.min(left))
}

/// How a container has ended.
async fn wait_for(host: &dyn Host, name: &str) -> Result<ContainerState> {
    let mut answered = Instant::now();
    loop {
        match host.state(name).await {
            Ok(Some(state)) if !state.running => return Ok(state),
            Ok(Some(_)) => answered = Instant::now(),
            Ok(None) => return Err(Error::conflict("Its container was removed.")),
            Err(error) if answered.elapsed() > NO_ANSWER => return Err(error),
            Err(_) => {}
        }
        sleep(LOOK_EVERY).await;
    }
}

/// A time for people, such as "2 minutes and 5 seconds".
fn took(ms: i64) -> String {
    let many =
        |count: i64, what: &str| format!("{count} {what}{}", if count == 1 { "" } else { "s" });
    let seconds = (ms + 500) / 1000;
    match (seconds / 60, seconds % 60) {
        (0, 0) => "less than a second".to_owned(),
        (0, seconds) => many(seconds, "second"),
        (minutes, 0) => many(minutes, "minute"),
        (minutes, seconds) => {
            format!("{} and {}", many(minutes, "minute"), many(seconds, "second"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{memory_for, took};

    #[test]
    fn running_apps_keep_their_memory() {
        // The limit of the app, what is free, and what the command gets.
        for (app, free, gets) in [
            (512, 4000, Some(512)),
            (2048, 1256, Some(1000)),
            (2048, 512, Some(256)),
            (2048, 500, None),
            (128, 384, Some(128)),
            (128, 100, None),
        ] {
            assert_eq!(memory_for(app, free), gets, "{app} {free}");
        }
    }

    #[test]
    fn times_are_for_people() {
        for (ms, text) in [
            (20, "less than a second"),
            (1400, "1 second"),
            (59_600, "1 minute"),
            (125_000, "2 minutes and 5 seconds"),
        ] {
            assert_eq!(took(ms), text);
        }
    }
}
