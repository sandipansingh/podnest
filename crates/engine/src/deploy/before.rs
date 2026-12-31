//! The command that runs before a deploy goes live, such as database migrations.
//!
//! It runs in a container of its own, made from the new image. That container stays until the
//! deploy ends, and it goes on when engine crashes. So the next try can see that the command has
//! started already, and waits for it instead of running it twice.

use std::{collections::VecDeque, time::Duration};

use futures_util::{TryStreamExt, future::BoxFuture};
use podnest_actions::areas::services::{AppSettings, Found};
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

/// The label with a service's ID on the container of its command.
const BEFORE: &str = "dev.podnest.before";
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// A command that waits for an answer nobody gives must not block all later deploys.
const LONGEST: Duration = Duration::from_secs(60 * 60);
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
    let Some(command) = AppSettings::read(&row.settings.0)?.before_live_command else {
        return Ok(());
    };
    let name = name(row);
    let service = &found.service.id;
    // One of a deploy that was stopped a moment ago. Two at once could break the database.
    for other in host.list().await? {
        if other.labels.get(BEFORE) == Some(service) && other.name != name {
            end(host, &other.name).await?;
        }
    }

    match host.state(&name).await? {
        Some(state) if has_started(&state) => {
            log.say(
                "Podnest was interrupted after the command before going live had started. It was \
                 not started again. This is all it has written:",
            )
            .await;
        }
        _ => {
            for first in inventory::iter::<BeforeCommand> {
                if let Some(text) = (first.run)(engine, row, stop).await? {
                    log.say(&text).await;
                }
            }
            network::ensure(&engine.cx.db, host, &found.service.environment_id).await?;
            // Made, but never started.
            host.remove(&name).await?;
            log.say("Running the command before going live").await;
            host.start(&spec(engine, found, row, command)?).await?;
        }
    }
    let lines = BuildLog::new(log.sender(), &super::values(&super::open_env(&engine.cx, row)?));
    follow(host, &name, &lines).await?;
    log.say("The command before going live is done").await;
    Ok(())
}

/// Ends the command of a deploy if it still runs, and forgets that it ran.
pub(super) async fn remove(host: &dyn Host, row: &deploys::Model) -> Result<()> {
    end(host, &name(row)).await
}

fn name(row: &deploys::Model) -> String {
    format!("{}-before", row.id)
}

fn has_started(state: &ContainerState) -> bool {
    state.running || state.exit_code.is_some()
}

async fn end(host: &dyn Host, name: &str) -> Result<()> {
    if host.state(name).await?.is_some_and(|state| state.running) {
        host.stop(name, GRACE).await?;
    }
    host.remove(name).await
}

/// Like the app itself, but it runs once, and nobody can visit it.
fn spec(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    command: String,
) -> Result<ContainerSpec> {
    let app = super::spec(engine, found, row)?;
    Ok(ContainerSpec {
        name: name(row),
        entrypoint: Some(vec!["/bin/sh".into(), "-c".into()]),
        command: Some(vec![command]),
        aliases: vec![],
        labels: [(BEFORE.to_owned(), found.service.id.clone())].into(),
        restart: false,
        ..app
    })
}

/// Writes down what the command says until it ends. Fails if it failed.
async fn follow(host: &dyn Host, name: &str, log: &BuildLog) -> Result<()> {
    let start = Instant::now();
    let mut answered = start;
    let mut since = 0;
    let mut last = VecDeque::new();
    let state = loop {
        let left = LONGEST.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(Error::conflict(
                "The command before going live did not end within an hour, so it was stopped.",
            ));
        }
        // Looked at first, so that nothing it wrote before its end is missed.
        let state = host.state(name).await;
        let read = async {
            let mut lines = host.logs(name, since, true).await?;
            while let Some(line) = lines.try_next().await? {
                since = line.at_ms + 1;
                log.line("before", line.stream, &line.text).await;
                last.push_back(line.text);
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
