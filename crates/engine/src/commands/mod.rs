//! Runs one command in a fresh copy of an app, such as a database migration.
//!
//! The copy is a container of its own, made from the version that is live. The app goes on untouched.
//! The container also goes on when this program ends. So the next try finds it and waits for it, and
//! never starts a command twice.

mod output;

use std::{sync::Arc, time::Duration};

use futures_util::TryStreamExt;
use podnest_actions::areas::{
    backups::refuse_while_going_back,
    commands::{OPEN, RUN},
    deploys::{EnvValue, Hidden, open_env},
    services::Found,
    volumes,
};
use podnest_core::{ContainerSpec, Error, Extras, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::{command_runs, deploys, jobs, services},
    kinds::{CommandState, JobState, ServiceKind},
    queue::{Job, JobKind},
    sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, UpdateMany, sea_query::Expr,
    },
};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};
use tokio_util::sync::CancellationToken;

use crate::{
    Engine, backups, compose, crons,
    deploy::{self, SERVICE},
    host::{ContainerState, ENVIRONMENT, Host},
    network,
    work::{Every, Handler},
};
use output::Output;

/// The label with the ID of the run on its container.
pub(crate) const COMMAND: &str = "dev.podnest.command";
/// Nobody expects a command that starts much later, such as when a server is back after a day.
const LATE_MS: i64 = 15 * 60 * 1000;
/// How long a command may take to end by itself when it is asked to.
const GRACE: Duration = Duration::from_secs(10);
/// What it writes is saved this often at first, because somebody watches, and later less often.
const SAVE_EVERY: Duration = Duration::from_secs(1);
const SAVE_LATER: Duration = Duration::from_secs(5);
const AT_FIRST: Duration = Duration::from_secs(5 * 60);
/// Docker or the way to the server may be gone for a moment.
const NO_ANSWER: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// How many runs of an app are kept.
const KEPT: u64 = 50;

inventory::submit! {
    Handler {
        kind: JobKind::Command,
        name: RUN,
        run: |engine, job, stop| Box::pin(async move { run(&engine, &job, &stop).await }),
    }
}

inventory::submit! {
    Every { name: "commands", seconds: 30, run: |engine| Box::pin(async move { end_lost(&engine).await }) }
}

pub(crate) const NO_SHELL: &str = "Commands need /bin/sh, and this app does not have it.";

/// How a run ended.
struct Ended {
    state: CommandState,
    exit_code: Option<i64>,
    message: Option<String>,
}

impl Ended {
    fn failed(message: impl Into<String>) -> Self {
        Self { state: CommandState::Failed, exit_code: None, message: Some(message.into()) }
    }
}

async fn find(engine: &Engine, id: &str) -> Result<Option<command_runs::Model>> {
    Ok(command_runs::Entity::find_by_id(id).one(engine.cx.db.read()).await?)
}

async fn run(engine: &Engine, job: &Job, stop: &CancellationToken) -> Result<()> {
    let id = job.payload["run_id"].as_str().unwrap_or_default();
    let Some(row) = find(engine, id).await? else { return Ok(()) };
    if !OPEN.contains(&row.state) {
        return Ok(());
    }
    let host = engine.host(&job.server_id).await;
    let result = async {
        let host = host.as_ref().map_err(|error| Error::conflict(error.public_message()))?;
        if row.started_at.is_none() && !start(engine, host, job, &row, stop).await? {
            return Ok(None);
        }
        // Read again, because now it says when it started.
        let Some(row) = find(engine, id).await? else { return Ok(None) };
        follow(engine, &**host, &row, stop).await
    };
    let ended = match result.await {
        Ok(Some(ended)) => ended,
        // Somebody else decides how it ends.
        Ok(None) => return Ok(()),
        Err(error) => {
            if let Error::Internal(cause) = &error {
                tracing::error!("the command {id}: {cause:#}");
            }
            Ended::failed(error.public_message())
        }
    };
    // Its container first, so that nothing of a command that is over still runs.
    if let Ok(host) = host
        && let Err(error) = remove(&*host, id).await
    {
        // `end_forgotten` tries again.
        tracing::warn!("the container of the command {id} stays for now: {error}");
    }
    end(engine, &row, ended).await
}

/// Returns `false` if it must not start any more.
async fn start(
    engine: &Engine,
    host: &Arc<dyn Host>,
    job: &Job,
    row: &command_runs::Model,
    stop: &CancellationToken,
) -> Result<bool> {
    // A copy of the files of the app, or a move, must not find a new writer in the middle.
    let _held = tokio::select! {
        held = compose::lock_soon(&row.service_id) => held?,
        () = stop.cancelled() => return Ok(false),
    };
    if engine.cx.clock.now_ms() - row.created_at > LATE_MS {
        return Err(Error::conflict(
            "Podnest could not start it within 15 minutes, so it did not run.",
        ));
    }
    let (found, live) = live_version(engine, &row.service_id, &job.server_id).await?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::conflict("Only an app can run a command in a fresh copy."));
    }
    let own = [(COMMAND.to_owned(), row.id.clone())];
    let spec = copy(engine, &found, &live, &row.id, &row.command, own).await?;
    prepare(engine, &**host, &found, &spec).await?;
    if !begin(engine, row, live.number).await? {
        return Ok(false);
    }
    launch(engine, &**host, &live, &spec).await?;
    Ok(true)
}

/// The version that a command gets a copy of. Fails while nothing may write to the app's files. The
/// caller holds `compose::lock` of the app until the container is there.
pub(crate) async fn live_version(
    engine: &Engine,
    service_id: &str,
    server_id: &str,
) -> Result<(Found, deploys::Model)> {
    let db = engine.cx.db.read();
    let found = Found::find_active(db, service_id).await?;
    if found.service.server_id != server_id {
        return Err(Error::conflict("The app moved to another server. Run the command again."));
    }
    refuse_while_going_back(db, service_id).await?;
    if backups::is_restoring(db, service_id).await? {
        return Err(Error::conflict("The files of this app are being restored. Try again later."));
    }
    let live = found.service.live_deploy_id.as_deref();
    let live = live.ok_or_else(|| Error::conflict("No version of this app is live."))?;
    let live = deploy::find(engine, live).await?;
    Ok((found, live))
}

/// Makes what the container of a command needs.
pub(crate) async fn prepare(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    spec: &ContainerSpec,
) -> Result<()> {
    network::ensure(&engine.cx.db, host, &spec.environment_id).await?;
    let files = volumes::of(engine.cx.db.read(), &found.service.id).await?;
    deploy::files::put(engine, host, found, &files).await
}

/// Starts the container of a command, and says in words for people why that did not work.
pub(crate) async fn launch(
    engine: &Engine,
    host: &dyn Host,
    live: &deploys::Model,
    spec: &ContainerSpec,
) -> Result<()> {
    match host.start(spec).await {
        Ok(_) => Ok(()),
        Err(Error::NotFound { what }) if what == "image" => Err(Error::conflict(
            "The live version is not on the server any more. Please deploy it again.",
        )),
        Err(error) => {
            let said = error.public_message();
            let no_shell = said.contains("/bin/sh") && said.contains("no such file");
            Err(match no_shell {
                true => Error::conflict(NO_SHELL),
                false => Error::conflict(hidden(engine, live).await?.hide(&said)),
            })
        }
    }
}

/// Written down before the container is made, so that the command never starts a second time.
async fn begin(engine: &Engine, row: &command_runs::Model, version: i64) -> Result<bool> {
    let tx = engine.cx.db.begin_write().await?;
    let begun = command_runs::Entity::update_many()
        .col_expr(command_runs::Column::State, Expr::value(CommandState::Running))
        .col_expr(command_runs::Column::StartedAt, Expr::value(engine.cx.clock.now_ms()))
        .col_expr(command_runs::Column::Version, Expr::value(version))
        .filter(command_runs::Column::Id.eq(&row.id))
        .filter(command_runs::Column::State.eq(CommandState::Waiting))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    Ok(begun.rows_affected == 1)
}

/// Like the app itself, with its env vars, volumes and limits. But it runs once, nobody can visit it,
/// and nothing finds it by the name of the app. `own` are labels that say what it is for.
pub(crate) async fn copy(
    engine: &Engine,
    found: &Found,
    live: &deploys::Model,
    name: &str,
    command: &str,
    own: impl IntoIterator<Item = (String, String)>,
) -> Result<ContainerSpec> {
    let mut app = deploy::spec(engine, found, live).await?;
    // The app gets the new password of a database when it starts again. Its version must not change
    // while it runs, so only the command knows it now.
    let newer = deploy::newer_env(engine, found, live).await?.unwrap_or_default();
    let can_be_new = |value: &EnvValue| value.database.is_some() || value.template.is_some();
    let of_databases = newer.iter().filter(|(_, value)| can_be_new(value));
    app.env.extend(of_databases.map(|(name, value)| (name.clone(), value.value.clone())));
    Ok(ContainerSpec {
        entrypoint: Some(vec!["/bin/sh".into(), "-c".into()]),
        command: Some(vec![command.to_owned()]),
        ..alone(app, name, &found.service.id, own)
    })
}

/// Makes the container of a command out of that of its app.
pub(crate) fn alone(
    app: ContainerSpec,
    name: &str,
    service_id: &str,
    own: impl IntoIterator<Item = (String, String)>,
) -> ContainerSpec {
    ContainerSpec {
        name: name.to_owned(),
        aliases: vec![],
        ports: vec![],
        // Without the label of a deploy, or it would pass for the app.
        labels: own.into_iter().chain([(SERVICE.to_owned(), service_id.to_owned())]).collect(),
        restart: false,
        // A shell as the first process does not hear that it should stop.
        extras: Extras { init: true, health: None, ..app.extras.clone() },
        ..app
    }
}

async fn hidden(engine: &Engine, live: &deploys::Model) -> Result<Hidden> {
    Ok(Hidden::new(secrets(engine, live).await?))
}

/// All values of the env vars that the command sees, and those that the app itself still has.
pub(crate) async fn secrets(engine: &Engine, live: &deploys::Model) -> Result<Vec<Secret>> {
    let mut values: Vec<_> = deploy::values(&open_env(&engine.cx, live)?).into_values().collect();
    let found = Found::find(engine.cx.db.read(), &live.service_id).await?;
    if let Some(newer) = deploy::newer_env(engine, &found, live).await? {
        values.extend(deploy::values(&newer).into_values());
    }
    Ok(values)
}

/// What has to happen to a command that runs.
enum Now {
    GoOn,
    /// Somebody asked for the end, its time is over, or its app is gone.
    End(Ended),
}

struct Follow<'a> {
    engine: &'a Engine,
    host: &'a dyn Host,
    row: &'a command_runs::Model,
    output: Output,
    /// The image has no shell to run it.
    no_shell: bool,
    /// Why it was stopped, if it was.
    ended: Option<Ended>,
}

/// Saves what the command writes until it ends. `None` when another worker has the job.
async fn follow(
    engine: &Engine,
    host: &dyn Host,
    row: &command_runs::Model,
    stop: &CancellationToken,
) -> Result<Option<Ended>> {
    let live = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&row.service_id))
        .filter(deploys::Column::Number.eq(row.version))
        .one(engine.cx.db.read())
        .await?;
    // Without them, nothing that it writes may be shown.
    let live = live.ok_or_else(|| Error::conflict("The version it was made from is gone."))?;
    let output = Output::new(hidden(engine, &live).await?);
    let mut follow = Follow { engine, host, row, output, no_shell: false, ended: None };
    tokio::select! {
        biased;
        () = stop.cancelled() => Ok(None),
        ended = follow.until_it_ends() => ended.map(Some),
    }
}

impl Follow<'_> {
    async fn until_it_ends(&mut self) -> Result<Ended> {
        let mut since = 0;
        let mut answered = Instant::now();
        let last = loop {
            // Looked at first, so that nothing it wrote before its end is missed.
            let state = self.host.state(&self.row.id).await;
            let read = match &state {
                Ok(Some(_)) => self.read(&mut since).await,
                _ => Ok(()),
            };
            match (state, read) {
                (Ok(Some(state)), Ok(())) if !state.running => break Some(state),
                (Ok(None), _) => break None,
                (Err(error), _) | (_, Err(error)) => {
                    if answered.elapsed() > NO_ANSWER {
                        self.save().await?;
                        return Err(error);
                    }
                }
                _ => answered = Instant::now(),
            }
            sleep(LOOK_EVERY).await;
        };
        self.save().await?;
        if let Some(ended) = self.ended.take() {
            return Ok(ended);
        }
        // Somebody may have asked for the end just before it came by itself.
        let row = find(self.engine, &self.row.id).await?;
        if let Some(message) = row.and_then(|row| row.message) {
            return Ok(Ended::failed(message));
        }
        Ok(last.map_or_else(
            || {
                Ended::failed(
                    "Its container is gone, so nobody knows how it ended. This happens when the app \
                     moves to another server or leaves the server's own network, or the server \
                     restarts at the wrong moment.",
                )
            },
            |state| match state.exit_code {
                // The words of Docker's `init`, which starts the shell.
                Some(127) if self.no_shell => Ended { exit_code: None, ..Ended::failed(NO_SHELL) },
                _ => how(&state),
            },
        ))
    }

    /// Reads until the container stops, or the connection breaks.
    async fn read(&mut self, since: &mut i64) -> Result<()> {
        let mut lines = self.host.logs(&self.row.id, *since, true).await?;
        let start = Instant::now();
        let mut look = interval(SAVE_EVERY);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut saved = Instant::now();
        loop {
            tokio::select! {
                _ = look.tick() => {
                    let every = if start.elapsed() < AT_FIRST { SAVE_EVERY } else { SAVE_LATER };
                    if saved.elapsed() + LOOK_EVERY >= every {
                        self.save().await?;
                        saved = Instant::now();
                    }
                    if self.ended.is_none()
                        && let Now::End(ended) = self.now().await?
                    {
                        self.ended = Some(ended);
                    }
                    // At each look, until it worked. Docker may not answer once.
                    if self.ended.is_some()
                        && let Err(error) = stop(self.host, &self.row.id).await
                    {
                        let id = &self.row.id;
                        tracing::warn!("the command {id} does not stop, trying again: {error}");
                    }
                }
                line = lines.try_next() => match line? {
                    Some(line) => {
                        *since = line.at_ms + 1;
                        self.no_shell |= line.text.contains("exec /bin/sh failed: No such file");
                        self.output.push(&line.text);
                    }
                    None => return Ok(()),
                },
            }
        }
    }

    async fn now(&self) -> Result<Now> {
        let Some(row) = find(self.engine, &self.row.id).await? else {
            // Nobody can read how it ended.
            return Ok(Now::End(Ended::failed("Its app is gone.")));
        };
        if row.state == CommandState::Stopping {
            return Ok(Now::End(match row.message {
                Some(message) => Ended::failed(message),
                None => Ended { state: CommandState::Stopped, exit_code: None, message: None },
            }));
        }
        let started = self.row.started_at.unwrap_or(self.row.created_at);
        if self.engine.cx.clock.now_ms() - started >= self.row.limit_minutes * 60_000 {
            let unit = if self.row.limit_minutes == 1 { "minute" } else { "minutes" };
            return Ok(Now::End(Ended::failed(format!(
                "It was stopped, because it took longer than {} {unit}.",
                self.row.limit_minutes
            ))));
        }
        match Found::find_active(self.engine.cx.db.read(), &self.row.service_id).await {
            Ok(_) => Ok(Now::GoOn),
            Err(Error::NotFound { .. }) => {
                Ok(Now::End(Ended::failed("It was stopped, because its app was deleted.")))
            }
            Err(error) => Err(error),
        }
    }

    async fn save(&mut self) -> Result<()> {
        let Some(text) = self.output.changed() else { return Ok(()) };
        let tx = self.engine.cx.db.begin_write().await?;
        open(&self.row.id)
            .col_expr(command_runs::Column::Output, Expr::value(text))
            .exec(&*tx)
            .await?;
        tx.commit().await
    }
}

fn how(state: &ContainerState) -> Ended {
    match problem(state) {
        None => Ended { state: CommandState::Done, exit_code: Some(0), message: None },
        Some(message) => Ended { exit_code: state.exit_code, ..Ended::failed(message) },
    }
}

/// Why a command in a container that is over did not end well.
pub(crate) fn problem(state: &ContainerState) -> Option<String> {
    Some(match state.exit_code {
        Some(0) => return None,
        _ if state.out_of_memory => {
            "It needed more memory than the app may use, so it was ended.".to_owned()
        }
        _ if state.perhaps_out_of_memory() => {
            "It was killed, most likely because it needed more memory than the app may use."
                .to_owned()
        }
        Some(code) => format!("The command ended with code {code}."),
        // Podnest or Docker ended between making the container and starting it.
        None => "It was interrupted before the command could start.".to_owned(),
    })
}

/// An open run, to change it.
fn open(id: &str) -> UpdateMany<command_runs::Entity> {
    command_runs::Entity::update_many()
        .filter(command_runs::Column::Id.eq(id))
        .filter(command_runs::Column::State.is_in(OPEN))
}

/// Saves how a run ended. The first one to say so counts.
async fn end(engine: &Engine, row: &command_runs::Model, ended: Ended) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    open(&row.id)
        .col_expr(command_runs::Column::State, Expr::value(ended.state))
        .col_expr(command_runs::Column::ExitCode, Expr::value(ended.exit_code))
        .col_expr(command_runs::Column::Message, Expr::value(ended.message))
        .col_expr(command_runs::Column::FinishedAt, Expr::value(engine.cx.clock.now_ms()))
        .exec(&*tx)
        .await?;
    remove_old(&tx, &row.service_id).await?;
    tx.commit().await
}

async fn remove_old(tx: &WriteTx, service_id: &str) -> Result<()> {
    let old = command_runs::Entity::find()
        .filter(command_runs::Column::ServiceId.eq(service_id))
        .order_by_desc(command_runs::Column::Id)
        .offset(KEPT)
        .limit(1000)
        .all(&**tx)
        .await?;
    let old: Vec<_> = old.into_iter().filter(|row| !OPEN.contains(&row.state)).collect();
    if old.is_empty() {
        return Ok(());
    }
    jobs::Entity::delete_many()
        .filter(jobs::Column::Id.is_in(old.iter().filter_map(|row| row.job_id.as_deref())))
        .filter(jobs::Column::State.is_not_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    command_runs::Entity::delete_many()
        .filter(command_runs::Column::Id.is_in(old.iter().map(|row| row.id.as_str())))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// Ends the runs whose job is over without having said so, such as one that was interrupted twice.
/// `end_forgotten` then removes their containers.
async fn end_lost(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let rows = command_runs::Entity::find().filter(command_runs::Column::State.is_in(OPEN));
    for row in rows.all(db).await? {
        let job = jobs::Entity::find_by_id(row.job_id.clone().unwrap_or_default()).one(db).await?;
        if job.is_some_and(|job| matches!(job.state, JobState::Waiting | JobState::Running)) {
            continue;
        }
        let message = "It was interrupted, so nobody knows how it ended.";
        end(engine, &row, Ended::failed(message)).await?;
    }
    Ok(())
}

/// Ends the containers of commands that are over. `containers` was read before this looks at the
/// database, so a new one is never taken for an old one.
pub(crate) async fn end_forgotten(
    engine: &Engine,
    host: &dyn Host,
    containers: &[ContainerState],
) -> Result<()> {
    for state in containers {
        let Some(id) = run_of(state) else { continue };
        let open = match crons::copy::is_one(state) {
            true => crons::copy::is_open(engine, id).await?,
            false => find(engine, id).await?.map(|row| OPEN.contains(&row.state)),
        };
        let over = match open {
            Some(open) => !open,
            // The row is gone with the history of its app, such as after a move to another team.
            // One of an unknown app may belong to another install that uses the same Docker.
            None => state.name == id && is_known(engine, state).await?,
        };
        // It must not keep `repair` from the apps. The next round tries again.
        if over && let Err(error) = remove(host, id).await {
            tracing::warn!("the container of the command {id} stays for now: {error}");
        }
    }
    Ok(())
}

async fn is_known(engine: &Engine, state: &ContainerState) -> Result<bool> {
    let Some(service) = state.labels.get(SERVICE) else { return Ok(false) };
    let row = services::Entity::find_by_id(service).one(engine.cx.db.read()).await?;
    Ok(row.is_some())
}

/// The run that a container was made for, also if it is one of a scheduled job. An image can have the
/// label too, but `Host` empties it.
pub(crate) fn run_of(state: &ContainerState) -> Option<&str> {
    state.labels.get(COMMAND).map(String::as_str).filter(|id| !id.is_empty())
}

/// Stops the commands of an app before something needs its files to stand still, as the app itself is
/// stopped too. The caller keeps new ones away.
pub(crate) async fn make_way(
    engine: &Engine,
    host: &dyn Host,
    service_id: &str,
    containers: &[ContainerState],
) -> Result<()> {
    let why = "It was stopped, because Podnest had to stop the app for a moment, such as to copy its \
               files for a backup.";
    stop_all(engine, host, service_id, containers.iter(), why).await
}

/// Stops the commands of an app that are still in the environment it was in before.
pub(crate) async fn leave(engine: &Engine, host: &dyn Host, found: &Found) -> Result<()> {
    let id = &found.service.id;
    let open = command_runs::Entity::find()
        .filter(command_runs::Column::ServiceId.eq(id))
        .filter(command_runs::Column::State.is_in(OPEN));
    let db = engine.cx.db.read();
    if open.one(db).await?.is_none() && !crons::copy::has_open(engine, id).await? {
        return Ok(());
    }
    // One that starts at this moment is in the list afterwards. The next ones see the new place.
    let _held = compose::lock_soon(id).await?;
    let containers = host.list().await?;
    let here = &found.service.environment_id;
    let elsewhere = containers.iter().filter(|state| state.labels.get(ENVIRONMENT) != Some(here));
    let why = "It was stopped, because the app moved to another environment.";
    stop_all(engine, host, id, elsewhere, why).await
}

async fn stop_all(
    engine: &Engine,
    host: &dyn Host,
    service_id: &str,
    containers: impl Iterator<Item = &ContainerState>,
    why: &str,
) -> Result<()> {
    for state in containers {
        let own = state.labels.get(SERVICE).is_some_and(|id| id == service_id);
        let Some(id) = run_of(state).filter(|_| own && state.running) else { continue };
        if crons::copy::is_one(state) {
            // Whoever follows it sees that it ended, and says that it was cut off.
            stop(host, id).await?;
            continue;
        }
        let tx = engine.cx.db.begin_write().await?;
        open(id)
            .filter(command_runs::Column::State.eq(CommandState::Running))
            .col_expr(command_runs::Column::State, Expr::value(CommandState::Stopping))
            .col_expr(command_runs::Column::Message, Expr::value(why))
            .exec(&*tx)
            .await?;
        tx.commit().await?;
        stop(host, id).await?;
    }
    Ok(())
}

pub(crate) async fn stop(host: &dyn Host, id: &str) -> Result<()> {
    match host.stop(id, GRACE).await {
        Err(Error::NotFound { .. }) => Ok(()),
        stopped => stopped,
    }
}

pub(crate) async fn remove(host: &dyn Host, id: &str) -> Result<()> {
    if host.state(id).await?.is_some_and(|state| state.running) {
        stop(host, id).await?;
    }
    host.remove(id).await
}
