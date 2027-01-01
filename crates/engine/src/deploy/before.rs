//! The command that runs before a deploy goes live, such as database migrations.
//!
//! It runs in a container of its own, made from the new image. That container stays until the
//! deploy ends, and it goes on when engine crashes. So the next try can see that the command has
//! started already, and waits for it instead of running it twice.
//!
//! The container is named after the service, so Docker itself allows only one at a time. Two at once
//! could break the database.

use std::{collections::VecDeque, time::Duration};

use futures_util::{TryStreamExt, future::BoxFuture};
use podnest_actions::areas::{
    deploys::{RUNNING, holds},
    services::{AppSettings, Found},
    volumes,
};
use podnest_core::{ContainerSpec, Error, Result};
use podnest_db::entities::deploys;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::log::Writer;
use crate::{
    Engine,
    build::output::BuildLog,
    host::{ContainerState, Host},
    network,
};

/// The label with a deploy's ID on the container of its command.
const BEFORE: &str = "dev.podnest.before";
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// A command that waits for an answer nobody gives must not block all later deploys. An app can have
/// another limit. The time starts again when engine does.
const USUAL_MINUTES: u32 = 60;
/// Time to end well after it was asked to stop.
const GRACE: Duration = Duration::from_secs(20);
/// Docker or the way to the server may be gone for a moment.
const NO_ANSWER: Duration = Duration::from_secs(60);
const LAST_LINES: usize = 10;

/// Something that must be done right before the command of a deploy, such as saving its database.
/// Register it next to its own code with `inventory::submit!`.
///
/// It is only called for an app that has a command. The old version is still live. The text it
/// returns goes into the deploy's log. After an error, the command does not run and the deploy
/// fails. If engine crashes before the command has started, it is called again.
///
/// When the deploy is stopped, the token is canceled and the deploy waits for you, so end soon.
pub struct BeforeCommand {
    pub name: &'static str,
    pub run: for<'a> fn(&'a Engine, &'a deploys::Model, &'a CancellationToken) -> Answer<'a>,
}

type Answer<'a> = BoxFuture<'a, Result<Option<String>>>;

inventory::collect!(BeforeCommand);

/// Runs the command of a deploy, if its app has one, and waits for it.
pub(super) async fn run(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    log: &Writer,
    stop: &CancellationToken,
) -> Result<()> {
    let settings = AppSettings::read(&row.settings.0)?;
    let Some(command) = settings.before_live_command else { return Ok(()) };
    let minutes = settings.before_live_minutes.unwrap_or(USUAL_MINUTES);
    let name = name(&found.service.id);
    let mut old = host.state(&name).await?;
    // Of a deploy that was stopped a moment ago, or made but never started.
    if let Some(other) = old.take_if(|old| !belongs(old, &row.id) || !has_started(old)) {
        end(host, &other).await?;
    }
    // The command can change the files of the app, so no backup may copy them meanwhile.
    let _held;
    if old.is_some() {
        _held = super::hold(found, log, stop).await?;
        log.say(
            "Podnest was interrupted after the command before going live had started. It was not \
             started again. This is all it has written:",
        )
        .await;
    } else {
        may_start(engine, row).await?;
        for first in inventory::iter::<BeforeCommand> {
            // Not cut off in the middle when the deploy is stopped.
            if let Some(text) = (first.run)(engine, row, stop).await? {
                log.say(&text).await;
            }
        }
        network::ensure(&engine.cx.db, host, &found.service.environment_id).await?;
        // Not before the copy of the database: that is a job, and could wait behind a backup of this
        // app that waits for the lock.
        _held = super::hold(found, log, stop).await?;
        let volumes = volumes::of(engine.cx.db.read(), &found.service.id).await?;
        super::files::put(engine, host, found, &volumes).await?;
        // Much can have happened during a long copy.
        may_start(engine, row).await?;
        log.say("Running the command before going live").await;
        host.start(&spec(engine, found, row, command).await?).await?;
    }
    let lines = BuildLog::new(log.sender(), &super::values(&super::open_env(&engine.cx, row)?));
    // It builds nothing any more, so the next app gets its place.
    let ended = super::until(stop, follow(host, &name, minutes, &lines));
    engine.checking.during(&row.id, ended).await?;
    log.say("The command before going live is done").await;
    Ok(())
}

/// The old version can be live for days after going back. Its database must not change with every
/// push, so the command only runs for a version that can go live right after it.
async fn may_start(engine: &Engine, row: &deploys::Model) -> Result<()> {
    let db = engine.cx.db.read();
    if !RUNNING.contains(&super::find(engine, &row.id).await?.state) {
        return Err(super::stopped());
    }
    if holds(&Found::find_active(db, &row.service_id).await?.service, row) {
        return Err(Error::conflict(
            "Automatic deploys are paused, so the command before going live did not run. Resume \
             automatic deploys, then deploy again.",
        ));
    }
    Ok(())
}

/// Ends the command of a deploy if it still runs, and forgets that it ran.
pub(super) async fn remove(host: &dyn Host, row: &deploys::Model) -> Result<()> {
    match host.state(&name(&row.service_id)).await? {
        Some(state) if belongs(&state, &row.id) => end(host, &state).await,
        _ => Ok(()),
    }
}

/// Ends the commands of deploys that nobody works on any more.
pub(crate) async fn end_forgotten(
    engine: &Engine,
    host: &dyn Host,
    containers: &[ContainerState],
) -> Result<()> {
    for state in containers {
        let Some(deploy) = state.labels.get(BEFORE) else { continue };
        match super::find(engine, deploy).await {
            Ok(row) if RUNNING.contains(&row.state) => {}
            Ok(_) => end(host, state).await?,
            // It may belong to another install that uses the same Docker.
            Err(Error::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn name(service_id: &str) -> String {
    format!("{service_id}-before")
}

fn belongs(state: &ContainerState, deploy_id: &str) -> bool {
    state.labels.get(BEFORE).is_some_and(|id| id == deploy_id)
}

fn has_started(state: &ContainerState) -> bool {
    state.running || state.exit_code.is_some()
}

/// By its ID, because another deploy may use the name by now.
async fn end(host: &dyn Host, state: &ContainerState) -> Result<()> {
    if state.running {
        host.stop(&state.id, GRACE).await?;
    }
    host.remove(&state.id).await
}

/// Like the app itself, but it runs once, and nobody can visit it.
async fn spec(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    command: String,
) -> Result<ContainerSpec> {
    let app = super::spec(engine, found, row).await?;
    Ok(ContainerSpec {
        name: name(&found.service.id),
        entrypoint: Some(vec!["/bin/sh".into(), "-c".into()]),
        command: Some(vec![command]),
        aliases: vec![],
        labels: [(BEFORE.to_owned(), row.id.clone())].into(),
        restart: false,
        ..app
    })
}

/// Writes down what the command says until it ends. Fails if it failed.
async fn follow(host: &dyn Host, name: &str, minutes: u32, log: &BuildLog) -> Result<()> {
    let longest = Duration::from_secs(u64::from(minutes) * 60);
    let start = Instant::now();
    let mut answered = start;
    let mut since = 0;
    let mut last = VecDeque::new();
    let state = loop {
        let left = longest.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(Error::conflict(format!(
                "The command before going live did not end within its limit of {minutes} minute{}, so \
                 it was stopped. You can raise the limit in the app's settings.",
                if minutes == 1 { "" } else { "s" },
            )));
        }
        // Looked at first, so that nothing it wrote before its end is missed.
        let state = host.state(name).await;
        let read = async {
            let mut lines = host.logs(name, since, true).await?;
            while let Some(line) = lines.try_next().await? {
                since = line.at_ms + 1;
                log.line("before", line.stream, &line.text).await;
                // Hidden before it is cut, or a part of a secret could be left.
                last.push_back(log.hide(&line.text));
                if last.len() > LAST_LINES {
                    last.pop_front();
                }
            }
            Ok::<_, Error>(())
        };
        let read = tokio::time::timeout(left, read).await.unwrap_or(Ok(()));
        match (state, read) {
            (Ok(Some(state)), Ok(())) if !state.running => break state,
            (Ok(None), _) => {
                return Err(Error::conflict("The command before going live was removed."));
            }
            (Err(error), _) | (_, Err(error)) if answered.elapsed() > NO_ANSWER => {
                return Err(error);
            }
            (Err(_), _) | (_, Err(_)) => {}
            _ => answered = Instant::now(),
        }
        sleep(LOOK_EVERY).await;
    };
    if state.exit_code == Some(0) {
        return Ok(());
    }
    let mut reason = "The command before going live failed".to_owned();
    if state.out_of_memory {
        reason.push_str(", because it needed more memory than the app may use");
    } else if state.perhaps_out_of_memory() {
        reason.push_str(
            ". It was killed, most likely because it needed more memory than the app \
                         may use",
        );
    } else if let Some(code) = state.exit_code {
        reason.push_str(&format!(" with exit code {code}"));
    }
    reason.push_str(". The old version stays.");
    if !last.is_empty() {
        reason.push_str(" Its last lines:");
        for line in last {
            reason.push('\n');
            reason.extend(line.chars().take(500));
        }
    }
    Err(Error::conflict(reason))
}
