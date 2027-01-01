//! Runs a scheduled job in a container of its own, made from the live version of its app.
//!
//! A person can choose it, so that a deploy does not cut the job off. It is also for apps that only
//! have scheduled jobs, because nothing of them runs in between, and for images without a shell, where
//! nothing could find or stop a command in the container that runs. It can be a service of a Compose
//! project too. The container has the ID of the run as its name and goes on when this program ends, so
//! after a restart it is found again, and a command never starts twice.

use std::{collections::BTreeMap, time::Duration};

use futures_util::TryStreamExt;
use podnest_actions::areas::{
    compose::StackSettings,
    crons::{OPEN, hold_own_container, words},
    deploys::is_stopped,
    services::{Found, only_jobs},
};
use podnest_core::{ContainerSpec, Error, Extras, Result, Secret};
use podnest_db::{
    entities::{cron_runs, crons, deploys},
    kinds::{CronState, ServiceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};
use tokio_util::sync::CancellationToken;

use super::{
    Ended,
    output::Output,
    run::{AT_FIRST, SAVE_EVERY, SAVE_LATER, is_stopping, limit_of, save, too_long},
};
use crate::{
    Engine,
    commands::{self, COMMAND, NO_SHELL},
    compose::{self, Version},
    deploy,
    host::{ContainerState, Host},
};

/// The label with the version that the container was made from. Its run is in `COMMAND`.
const VERSION: &str = "dev.podnest.cron";
/// Errors go the same way as the rest. In two streams, their order would be lost.
const SHELL: [&str; 4] = ["/bin/sh", "-c", r#"exec /bin/sh -c "$1" 2>&1"#, "podnest"];
/// Docker or the way to the server may be gone for a moment.
const NO_ANSWER: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// How soon a run ends after somebody asked for it.
const LOOK_FOR_STOP: Duration = Duration::from_secs(1);

/// Whether a run has a container of its own, or needs one because nothing of its app runs all the
/// time.
pub(super) async fn is_for(
    engine: &Engine,
    cron: &crons::Model,
    found: &Found,
    run: &cron_runs::Model,
) -> Result<bool> {
    if run.started_at.is_some() {
        let host = engine.host(&found.service.server_id).await?;
        return Ok(host.state(&run.id).await?.is_some());
    }
    if cron.no_shell || cron.own_copy {
        return Ok(true);
    }
    // How the live version was made counts, and not what the app should be from its next deploy on.
    let Some(live) = &found.service.live_deploy_id else { return Ok(false) };
    Ok(found.service.kind == ServiceKind::App
        && only_jobs(&deploy::find(engine, live).await?.settings.0))
}

/// Whether the container of a command belongs to a scheduled job.
pub(crate) fn is_one(state: &ContainerState) -> bool {
    version_of(state).is_some()
}

fn version_of(state: &ContainerState) -> Option<&str> {
    state.labels.get(VERSION).map(String::as_str).filter(|id| !id.is_empty())
}

/// `None` if nobody knows this run.
pub(crate) async fn is_open(engine: &Engine, run_id: &str) -> Result<Option<bool>> {
    let run = cron_runs::Entity::find_by_id(run_id).one(engine.cx.db.read()).await?;
    Ok(run.map(|run| OPEN.contains(&run.state)))
}

/// Whether a job of this app runs now.
pub(crate) async fn has_open(engine: &Engine, service_id: &str) -> Result<bool> {
    let db = engine.cx.db.read();
    let jobs =
        crons::Entity::find().filter(crons::Column::ServiceId.eq(service_id)).all(db).await?;
    let open = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.is_in(jobs.iter().map(|cron| &*cron.id)))
        .filter(cron_runs::Column::State.is_in(OPEN));
    Ok(open.one(db).await?.is_some())
}

/// Starts the command, or finds it again after a restart, and waits for its end. `None` when somebody
/// else decides how it ended.
pub(super) async fn run(
    engine: &Engine,
    cron: &crons::Model,
    found: &Found,
    run: &cron_runs::Model,
    stop: &CancellationToken,
) -> Result<Option<Ended>> {
    let host = engine.host(&found.service.server_id).await?;
    let host = &*host;
    if run.started_at.is_none() {
        let started = tokio::select! {
            started = start(engine, host, cron, found, run) => started?,
            () = stop.cancelled() => return Ok(None),
        };
        match started {
            Start::Begun => {}
            Start::NotAnyMore => return Ok(None),
            Start::NoRoom(why) => {
                let message = Some(format!("It was skipped. {why}"));
                return Ok(Some(Ended { state: CronState::Skipped, message, ..Ended::failed() }));
            }
        }
    }
    let since = run.started_at.map_or(0, |at| engine.cx.clock.now_ms() - at);
    let left = limit_of(cron).saturating_sub(Duration::from_millis(since.max(0) as u64));
    let result = follow(engine, host, cron, run, left, stop).await;
    let goes_on = matches!(result, Ok(None)) && is_open(engine, &run.id).await?.is_some();
    // Nothing of a run that is over still runs. A deleted job takes its command with it.
    if !goes_on && let Err(error) = commands::remove(host, &run.id).await {
        // `commands::end_forgotten` tries again.
        tracing::warn!("the container of the run {} stays for now: {error}", run.id);
    }
    result
}

enum Start {
    Begun,
    /// Somebody stopped it while it waited.
    NotAnyMore,
    /// Its container does not fit in the limits, and why.
    NoRoom(String),
}

/// Like `run::begin`, and the container counts in the limits from now on.
async fn begin(engine: &Engine, found: &Found, run: &str, spec: &ContainerSpec) -> Result<Start> {
    let tx = engine.cx.db.begin_write().await?;
    let size = |amount: u64| i64::try_from(amount).unwrap_or(i64::MAX);
    let begun = cron_runs::Entity::update_many()
        .col_expr(cron_runs::Column::State, Expr::value(CronState::Running))
        .col_expr(cron_runs::Column::StartedAt, Expr::value(engine.cx.clock.now_ms()))
        .col_expr(cron_runs::Column::MemoryMb, Expr::value(size(spec.memory_mb)))
        .col_expr(cron_runs::Column::CpuMilli, Expr::value(spec.cpu_milli.map(size)))
        .filter(cron_runs::Column::Id.eq(run))
        .filter(cron_runs::Column::State.eq(CronState::Waiting))
        .exec(&*tx)
        .await?;
    if begun.rows_affected != 1 {
        return Ok(Start::NotAnyMore);
    }
    // Without a commit, it waits as before.
    match hold_own_container(&tx, found).await {
        Ok(()) => {}
        Err(Error::Conflict { message }) => return Ok(Start::NoRoom(message)),
        Err(error) => return Err(error),
    }
    tx.commit().await?;
    Ok(Start::Begun)
}

async fn start(
    engine: &Engine,
    host: &dyn Host,
    cron: &crons::Model,
    found: &Found,
    run: &cron_runs::Model,
) -> Result<Start> {
    let id = &found.service.id;
    // A copy of the files of the app, or a move, must not find a new writer in the middle.
    let _held = compose::lock_soon(id).await?;
    if is_off(engine, found).await? {
        return Err(Error::conflict("It is stopped, so its jobs do not run."));
    }
    let (found, live) = commands::live_version(engine, id, &found.service.server_id).await?;
    let own = [(COMMAND.to_owned(), run.id.clone()), (VERSION.to_owned(), live.id.clone())];
    let spec = match found.service.kind {
        ServiceKind::App => {
            commands::copy(engine, &found, &live, &run.id, &cron.command, own).await?
        }
        _ => commands::alone(part(engine, &found, &live, cron).await?, &run.id, id, own),
    };
    let (entrypoint, command) = match cron.no_shell {
        true => (words(&cron.command)?, None),
        false => (SHELL.map(str::to_owned).to_vec(), Some(vec![cron.command.clone()])),
    };
    let user = cron.run_as.clone().or_else(|| spec.extras.user.clone());
    let spec = ContainerSpec {
        entrypoint: Some(entrypoint),
        command,
        extras: Extras { user, ..spec.extras.clone() },
        ..spec
    };
    commands::prepare(engine, host, &found, &spec).await?;
    let start = begin(engine, &found, &run.id, &spec).await?;
    if matches!(start, Start::Begun) {
        commands::launch(engine, host, &live, &spec).await?;
    }
    Ok(start)
}

/// The container of the service that a job of a Compose project belongs to.
async fn part(
    engine: &Engine,
    found: &Found,
    live: &deploys::Model,
    cron: &crons::Model,
) -> Result<ContainerSpec> {
    let version = Version::open(engine, found, live)?;
    if version.settings.swarm {
        let why = "A project on a Docker Swarm cannot run a job in a copy of its container yet.";
        return Err(Error::conflict(why));
    }
    let volumes = compose::files::ensure_volumes(engine, found, &version).await?;
    let name = cron.part.as_deref().unwrap_or_default();
    let planned = compose::plan(found, &version, &volumes)?;
    let planned = planned.into_iter().find(|planned| planned.name == name);
    let gone = || Error::conflict(format!("This project has no service {name} any more."));
    Ok(planned.ok_or_else(gone)?.spec)
}

/// Why a command has to end before it does by itself.
enum Why {
    Asked,
    /// Its app is in the bin.
    NoApp,
    /// A person stopped its app. What runs in the container of the app ends with it too.
    AppStopped,
}

async fn follow(
    engine: &Engine,
    host: &dyn Host,
    cron: &crons::Model,
    run: &cron_runs::Model,
    left: Duration,
    stop: &CancellationToken,
) -> Result<Option<Ended>> {
    let state = host.state(&run.id).await?;
    // Without the values of its version, nothing that it writes may be shown.
    let hidden = match state.as_ref().and_then(version_of) {
        Some(version) => hidden(engine, cron, &deploy::find(engine, version).await?).await?,
        None => BTreeMap::new(),
    };
    let output = Output::new(&run.id);
    let mut lines = Lines { engine, run, hidden, output, since: 0, missing: false };
    let why = tokio::select! {
        biased;
        () = stop.cancelled() => return Ok(None),
        last = lines.until_it_ends(host, &run.id) => {
            let last = last?;
            // Somebody may have asked for the end just before it came by itself.
            if is_stopping(engine, run).await? {
                return Ok(Some(Ended::stopped(Some(lines.output.finish(&lines.hidden)))));
            }
            return Ok(Some(lines.end(cron, last)));
        }
        why = has_to_end(engine, cron, run) => Some(why),
        () = sleep(left) => None,
    };
    commands::stop(host, &run.id).await?;
    // What it wrote while it ended.
    if let Err(error) = lines.read(host, &run.id, false).await {
        tracing::warn!("the last lines of the run {} are missing: {error}", run.id);
    }
    let output = Some(lines.output.finish(&lines.hidden));
    let message = match why {
        Some(Why::Asked) => return Ok(Some(Ended::stopped(output))),
        Some(Why::NoApp) => "It was stopped, because its app was deleted.".to_owned(),
        Some(Why::AppStopped) => "It was stopped, because its app was stopped.".to_owned(),
        None => too_long(cron),
    };
    Ok(Some(Ended { message: Some(message), output, ..Ended::failed() }))
}

async fn hidden(
    engine: &Engine,
    cron: &crons::Model,
    live: &deploys::Model,
) -> Result<BTreeMap<String, Secret>> {
    let found = Found::find(engine.cx.db.read(), &live.service_id).await?;
    let values = match (&found.service.kind, &cron.part) {
        (ServiceKind::App, _) => commands::secrets(engine, live).await?,
        (_, part) => {
            let version = Version::open(engine, &found, live)?;
            let own = version.env_of(part.as_deref().unwrap_or_default())?;
            own.into_values().chain(version.env.into_values()).collect()
        }
    };
    Ok(values.into_iter().enumerate().map(|(at, value)| (at.to_string(), value)).collect())
}

/// Whether a person stopped the app or the project.
async fn is_off(engine: &Engine, found: &Found) -> Result<bool> {
    match found.service.kind {
        ServiceKind::App => is_stopped(engine.cx.db.read(), &found.service.id).await,
        _ => Ok(StackSettings::read(&found.service.settings.0)?.stopped),
    }
}

/// Comes back once the command has to end.
async fn has_to_end(engine: &Engine, cron: &crons::Model, run: &cron_runs::Model) -> Why {
    let look = async || {
        if is_stopping(engine, run).await? {
            return Ok(Some(Why::Asked));
        }
        let id = cron.service_id.as_deref().unwrap_or_default();
        match Found::find_active(engine.cx.db.read(), id).await {
            Ok(found) => Ok(is_off(engine, &found).await?.then_some(Why::AppStopped)),
            Err(Error::NotFound { .. }) => Ok(Some(Why::NoApp)),
            Err(error) => Err(error),
        }
    };
    loop {
        match look().await {
            Ok(Some(why)) => return why,
            Ok(None) => {}
            Err(error) => tracing::warn!("looking whether the run {} should stop: {error}", run.id),
        }
        sleep(LOOK_FOR_STOP).await;
    }
}

/// What a command writes.
struct Lines<'a> {
    engine: &'a Engine,
    run: &'a cron_runs::Model,
    hidden: BTreeMap<String, Secret>,
    output: Output,
    /// The time of the next line to read.
    since: i64,
    /// The image does not have the program that should start.
    missing: bool,
}

impl Lines<'_> {
    /// Returns what Docker says about the container at its end, if it is still there.
    async fn until_it_ends(&mut self, host: &dyn Host, id: &str) -> Result<Option<ContainerState>> {
        let mut answered = Instant::now();
        loop {
            // Looked at first, so that nothing it wrote before its end is missed.
            let state = host.state(id).await;
            let read = match &state {
                Ok(Some(_)) => self.read(host, id, true).await,
                _ => Ok(()),
            };
            match (state, read) {
                (Ok(Some(state)), Ok(())) if !state.running => return Ok(Some(state)),
                (Ok(None), _) => return Ok(None),
                (Err(error), _) | (_, Err(error)) => {
                    if answered.elapsed() > NO_ANSWER {
                        return Err(error);
                    }
                }
                _ => answered = Instant::now(),
            }
            sleep(LOOK_EVERY).await;
        }
    }

    /// With `follow`, reads until the container stops or the connection breaks.
    async fn read(&mut self, host: &dyn Host, id: &str, follow: bool) -> Result<()> {
        let mut lines = host.logs(id, self.since, follow).await?;
        let (begun, mut saved) = (Instant::now(), Instant::now());
        let mut look = interval(SAVE_EVERY);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                line = lines.try_next() => {
                    let Some(line) = line? else { return Ok(()) };
                    self.since = line.at_ms + 1;
                    // The words of Docker's `init`, which starts it.
                    self.missing |= line.text.contains(" exec ")
                        && line.text.contains(" failed: No such file");
                    self.output.push(line.text.as_bytes());
                    self.output.push(b"\n");
                }
                _ = look.tick() => {
                    let every = if begun.elapsed() < AT_FIRST { SAVE_EVERY } else { SAVE_LATER };
                    if saved.elapsed() >= every && let Some(text) = self.output.so_far(&self.hidden) {
                        // It is only for who watches. The whole of it is saved at the end.
                        if let Err(error) = save(self.engine, self.run, text).await {
                            tracing::warn!("saving what the run {id} wrote: {error}");
                        }
                        saved = Instant::now();
                    }
                }
            }
        }
    }

    fn end(self, cron: &crons::Model, last: Option<ContainerState>) -> Ended {
        let output = Some(self.output.finish(&self.hidden));
        let Some(last) = last else {
            let message = "Its container is gone, so nobody knows how it ended. This happens when \
                           the app moves to another server, or Podnest copies its files.";
            return Ended { message: Some(message.to_owned()), output, ..Ended::failed() };
        };
        match commands::problem(&last) {
            None => Ended { state: CronState::Done, exit_code: Some(0), message: None, output },
            Some(_) if self.missing && last.exit_code == Some(127) => {
                let message = match words(&cron.command) {
                    Ok(words) if cron.no_shell => {
                        format!("The image has no program {}.", words[0])
                    }
                    _ => format!("{NO_SHELL} A job can also run without a shell."),
                };
                Ended { message: Some(message), ..Ended::failed() }
            }
            message => Ended { exit_code: last.exit_code, message, output, ..Ended::failed() },
        }
    }
}
