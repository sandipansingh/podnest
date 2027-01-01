//! Starts Caddy again when it stopped, on every server, and tells the team.
//!
//! Docker does this after a crash, but gives up after one try when the server starts: if another
//! program holds port 80 in that moment, Caddy stays stopped. The dashboard has a button for it, but
//! people reach the dashboard through Caddy.
//!
//! **To keep it stopped on purpose**, a person takes its restart rule away with
//! `docker update --restart no`. Docker and Podnest then both leave it alone, also after a restart.

mod tell;

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use bollard::models::{ContainerInspectResponse, ContainerStateStatusEnum};
use futures_util::future::join_all;
use podnest_actions::areas::servers::{OFFLINE, WAITING};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{alerts, servers},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::time::{Instant, timeout, timeout_at};

use crate::{
    Engine,
    doctor::{caddy::comes_back, caddy::start, inspect},
    routes::Caddy,
    work::Every,
};

/// Everybody's next look waits for the slowest server, so this is all the time that one gets.
const LONGEST_ROUND: Duration = Duration::from_secs(90);
const LONGEST_LOOK: Duration = Duration::from_secs(20);
/// Another server's Docker can write anything as an ID or a time.
const LONGEST_NAME: usize = 100;
/// After the first try, twice as long after each one, up to an hour.
const FIRST_WAIT_MS: i64 = 60_000;
const LONGEST_WAIT_MS: i64 = 60 * 60_000;
/// These take about a day.
const MOST_TRIES: u32 = 30;
/// Caddy ran so long without a stop, so the trouble is over.
const STEADY_MS: i64 = 60_000;
/// After this time, a new stop has nothing to do with the last one.
const FORGET_MS: i64 = 10 * 60_000;

/// By the engine and the server. Only Caddys that stopped lately are in it.
static SEEN: LazyLock<Mutex<HashMap<(String, String), Seen>>> = LazyLock::new(Mutex::default);

inventory::submit! {
    Every {
        name: "front watch",
        seconds: 30,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

/// What the earlier looks saw. After a restart of engine it starts anew.
#[derive(Clone, Debug, Default)]
struct Seen {
    down: Option<Down>,
    /// Since when it runs, and which start that was.
    up: Option<(String, i64)>,
    tries: u32,
    next_ms: i64,
    gave_up: bool,
    /// Why the last try did not work.
    why: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Down {
    Gone,
    /// Docker starts it again and again.
    Crashes,
    /// Which container stopped, and when. Another one means that somebody works on it right now.
    Stopped(String),
}

enum Now {
    Down(Down),
    /// Which start it was.
    Runs(String),
    /// Somebody wants it to be stopped.
    OnPurpose,
    /// Docker is just removing it.
    Unsure,
}

impl Now {
    fn of(found: Option<ContainerInspectResponse>) -> Self {
        let Some(found) = found else { return Self::Down(Down::Gone) };
        let stays = comes_back(&found);
        let short = |text: Option<String>| -> String {
            text.unwrap_or_default().chars().take(LONGEST_NAME).collect()
        };
        let id = short(found.id);
        let state = found.state.unwrap_or_default();
        if state.status == Some(ContainerStateStatusEnum::REMOVING) {
            Self::Unsure
        } else if state.restarting == Some(true) {
            Self::Down(Down::Crashes)
        } else if state.running == Some(true) {
            Self::Runs(format!("{id} {}", short(state.started_at)))
        } else if stays {
            Self::Down(Down::Stopped(format!("{id} {}", short(state.finished_at))))
        } else {
            Self::OnPurpose
        }
    }
}

fn seen() -> MutexGuard<'static, HashMap<(String, String), Seen>> {
    SEEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Looks once at the Caddy of every server that answers.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let all = servers::Entity::find().all(db).await?;
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(tell::DOWN))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .all(db)
        .await?;
    let exists = |id: &str| all.iter().any(|server| server.id == id);
    seen().retain(|(worker, id), _| *worker != engine.worker || exists(id));
    let mut alerts = HashMap::new();
    for alert in open {
        match &alert.server_id {
            Some(id) if exists(id) => {
                alerts.insert(id.clone(), alert);
            }
            _ => tell::close(engine, alert, None).await?,
        }
    }
    // The team hears about a lost server from its own alert.
    let there = all.iter().filter(|server| ![WAITING, OFFLINE].contains(&&*server.status));
    let looks = there.map(async |server| {
        if let Err(error) = look_at(engine, server, alerts.get(&server.id)).await {
            tracing::warn!("the watch over Caddy on {}: {error}", server.name);
        }
    });
    join_all(looks).await;
    Ok(())
}

async fn look_at(
    engine: &Engine,
    server: &servers::Model,
    alert: Option<&alerts::Model>,
) -> Result<()> {
    let end = Instant::now() + LONGEST_ROUND;
    let caddy = engine.caddy(&server.id).await?;
    let docker = caddy.docker()?;
    let found = timeout(LONGEST_LOOK, inspect(&docker, caddy.container())).await;
    let now = Now::of(found.map_err(|_| Error::conflict("Docker takes too long to answer."))??);

    let key = (engine.worker.clone(), server.id.clone());
    let mut memory = seen().remove(&key).unwrap_or_default();
    let result = match now {
        Now::Unsure => Ok(true),
        Now::OnPurpose => match alert {
            Some(alert) => tell::close(engine, alert.clone(), None).await.map(|()| false),
            None => Ok(false),
        },
        Now::Runs(which) => runs(engine, server, &caddy, alert, &mut memory, which).await,
        Now::Down(down) => {
            is_down(engine, server, &caddy, alert, &mut memory, down, end).await.map(|()| true)
        }
    };
    // Kept after an error too, or a full disk would undo the limit on the tries.
    if !matches!(result, Ok(false)) {
        seen().insert(key, memory);
    }
    result.map(drop)
}

/// Returns whether there is still something to remember.
async fn runs(
    engine: &Engine,
    server: &servers::Model,
    caddy: &Caddy,
    alert: Option<&alerts::Model>,
    seen: &mut Seen,
    which: String,
) -> Result<bool> {
    if alert.is_none() && seen.down.is_none() {
        return Ok(false);
    }
    let now = engine.cx.clock.now_ms();
    let since = match &seen.up {
        Some((before, since)) if *before == which => *since,
        _ => now,
    };
    seen.up = Some((which, since));
    if let Some(alert) = alert
        && now - since >= STEADY_MS
        && timeout(LONGEST_LOOK, caddy.open_requests(&[])).await.is_ok_and(|asked| asked.is_ok())
    {
        tell::close(engine, alert.clone(), Some(&tell::back(engine, server))).await?;
    }
    Ok(alert.is_some() || now - since < FORGET_MS)
}

async fn is_down(
    engine: &Engine,
    server: &servers::Model,
    caddy: &Caddy,
    alert: Option<&alerts::Model>,
    seen: &mut Seen,
    down: Down,
    end: Instant,
) -> Result<()> {
    seen.up = None;
    // Whoever replaces or restarts it needs a moment, so one look proves nothing.
    if seen.down.as_ref() != Some(&down) {
        seen.down = Some(down);
        return Ok(());
    }
    let container = caddy.container();
    let why = match down {
        Down::Gone => tell::gone(server, container),
        Down::Crashes => tell::crashes(container),
        Down::Stopped(_) => {
            return start_again(engine, server, caddy, alert, seen, end).await;
        }
    };
    if alert.is_none() {
        tell::open(engine, server, &tell::down(engine, server, &why)).await?;
    }
    Ok(())
}

async fn start_again(
    engine: &Engine,
    server: &servers::Model,
    caddy: &Caddy,
    alert: Option<&alerts::Model>,
    seen: &mut Seen,
    end: Instant,
) -> Result<()> {
    let now = engine.cx.clock.now_ms();
    if seen.gave_up || now < seen.next_ms {
        return Ok(());
    }
    let container = caddy.container();
    if seen.tries >= MOST_TRIES {
        seen.gave_up = true;
        let notice = tell::gave_up(engine, server, container, seen.why.as_deref());
        if alert.is_some() {
            tell::send(engine, server, &notice).await?;
        } else {
            tell::open(engine, server, &notice).await?;
        }
        return Ok(());
    }
    let wait = FIRST_WAIT_MS << seen.tries.min(10);
    seen.next_ms = now + wait.min(LONGEST_WAIT_MS);
    seen.tries += 1;
    tracing::warn!("Caddy is stopped on {}. Starting it, try {}", server.name, seen.tries);
    let started = timeout_at(end, start(caddy)).await;
    let started = started.unwrap_or_else(|_| Err(Error::conflict("It takes too long to start.")));
    seen.why = match started {
        Ok(true) => None,
        Ok(false) => Some("Caddy started, but does not answer Podnest.".to_owned()),
        Err(error) => Some(tell::plain(&error.public_message())),
    };
    if let Some(why) = &seen.why {
        tracing::error!("Caddy does not start on {}: {why}", server.name);
        if alert.is_none() {
            let why = format!("{why} Podnest keeps trying.");
            tell::open(engine, server, &tell::down(engine, server, &why)).await?;
        }
        return Ok(());
    }
    // It kept its sites. What changed meanwhile comes now, or with the next repair.
    match timeout_at(end, engine.apply_routes(&server.id)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!("the sites of {} wait for repair: {error}", server.name),
        Err(_) => tracing::warn!("the sites of {} wait for repair", server.name),
    }
    // With an alert, the team hears that it is over once Caddy has run for a minute. And one
    // message is enough for somebody who stops it again and again.
    if alert.is_none() && seen.tries == 1 {
        tell::send(engine, server, &tell::again(engine, server, container)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bollard::models::{ContainerState, HostConfig, RestartPolicy, RestartPolicyNameEnum};

    use super::*;

    #[test]
    fn another_server_cannot_fill_the_memory() {
        let long = || Some("x".repeat(9_999_999));
        for running in [true, false] {
            let state = ContainerState {
                running: Some(running),
                started_at: long(),
                finished_at: long(),
                ..Default::default()
            };
            let rule = RestartPolicy {
                name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                maximum_retry_count: None,
            };
            let host_config = Some(HostConfig { restart_policy: Some(rule), ..Default::default() });
            let found = ContainerInspectResponse {
                id: long(),
                state: Some(state),
                host_config,
                ..Default::default()
            };
            let (Now::Runs(kept) | Now::Down(Down::Stopped(kept))) = Now::of(Some(found)) else {
                panic!("it runs or is stopped")
            };
            assert!(kept.len() <= 2 * LONGEST_NAME + 1);
        }
    }
}
