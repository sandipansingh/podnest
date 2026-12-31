//! Live apps that crash again and again. Docker starts them again, slower each time, so here the
//! team only hears about it, with the last lines of the app's log.

use std::{collections::HashMap, time::Duration};

use futures_util::TryStreamExt;
use podnest_actions::areas::deploys::open_env;
use podnest_core::{Clock, Error, Result, SystemClock};
use podnest_db::{
    entities::{alerts, deploys, servers, services},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::{Fact, Level};
use tokio::{sync::mpsc, time::timeout};

use super::{away, may_build, tell};
use crate::{
    Engine,
    build::output::BuildLog,
    deploy::copies::{names, wanted},
    sites::live,
    work::Every,
};

const RULE: &str = "app.crashing";
/// So many crashes, with no quiet time in between, are worth a message.
const CRASHES: u32 = 3;
/// Docker waits up to a minute before it starts a crashed container again, so less proves nothing.
const QUIET: Duration = Duration::from_secs(5 * 60);
const LAST_LINES: usize = 10;
const LOG_SINCE: Duration = Duration::from_secs(10 * 60);
const LOG_TIMEOUT: Duration = Duration::from_secs(5);

inventory::submit! {
    Every {
        name: "crashes",
        seconds: 60,
        run: |engine| Box::pin(async move { look_for_crashes(&engine).await }),
    }
}

/// What the earlier looks saw of a container. After a restart of engine it starts anew.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seen {
    /// Docker's count after the last quiet time.
    quiet: u32,
    last: u32,
    changed_ms: i64,
}

#[derive(Debug, PartialEq)]
enum Now {
    Crashing,
    Fine,
    /// Too early to say.
    Unsure,
}

impl Seen {
    fn new(restarts: u32, restarting: bool, now_ms: i64) -> Self {
        // One that waits for its next start right now did not have its crashes long ago.
        let quiet = if restarting { 0 } else { restarts };
        Self { quiet, last: restarts, changed_ms: now_ms }
    }

    fn look(&mut self, restarts: u32, restarting: bool, now_ms: i64) -> Now {
        // Docker counts from 0 again after a person or a reboot started the container.
        if restarts < self.last {
            *self = Self::new(restarts, restarting, now_ms);
        }
        if restarts > self.last || restarting {
            self.last = restarts;
            self.changed_ms = now_ms;
        }
        if self.last - self.quiet >= CRASHES {
            if now_ms - self.changed_ms < QUIET.as_millis() as i64 {
                return Now::Crashing;
            }
        } else if now_ms - self.changed_ms < QUIET.as_millis() as i64 {
            return Now::Unsure;
        }
        self.quiet = self.last;
        Now::Fine
    }
}

/// Looks once at every live app. While a server starts, crashes are normal: many apps crash until
/// their database is there.
pub async fn look_for_crashes(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let mut seen = engine.memory.crashes.lock().await;
    // Kept as they are until the end, so that an error on the way forgets nothing.
    let mut before = seen.clone();
    let mut after = HashMap::new();
    let known: Vec<alerts::Model> = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(RULE))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .all(db)
        .await?;
    let mut known: HashMap<String, alerts::Model> =
        known.into_iter().filter_map(|alert| Some((alert.service_id.clone()?, alert))).collect();
    let now = engine.cx.clock.now_ms();
    for server in servers::Entity::find().all(db).await? {
        let live = live(engine, &server.id).await?;
        let list = async { engine.host(&server.id).await?.list().await };
        let starts = !may_build(engine, &server.id).await?;
        let there = if starts || away(&server) {
            Err(Error::conflict("Nobody can say yet."))
        } else {
            list.await
        };
        let Ok(there) = there else {
            // Nobody knows how its apps are, so everything stays as it was.
            for (service, row) in live {
                known.remove(&service.id);
                for name in names(&row) {
                    if let Some(old) = before.remove(&name) {
                        after.insert(name, old);
                    }
                }
            }
            continue;
        };
        let there: HashMap<&str, _> = there.iter().map(|state| (&*state.name, state)).collect();
        for (service, row) in &live {
            let alert = known.remove(&service.id);
            // Repair makes a missing one again.
            let (mut crashing, mut fine) = (None, true);
            for name in wanted(engine, row).await? {
                let Some(state) = there.get(&*name) else {
                    fine = false;
                    continue;
                };
                let new = Seen::new(state.restarts, state.restarting, now);
                let mut one = before.remove(&name).unwrap_or(new);
                let found = one.look(state.restarts, state.restarting, now);
                after.insert(name.clone(), one);
                fine &= found == Now::Fine && state.running;
                if found == Now::Crashing {
                    crashing.get_or_insert(name);
                }
            }
            match (crashing, alert) {
                (Some(name), None) => tell_crashing(engine, service, row, &name).await?,
                (None, Some(alert)) if fine => {
                    let title = format!("{} runs again", service.name);
                    let text = "It has not crashed for 5 minutes.".to_owned();
                    let notice = tell::notice(engine, "app.recovered", Level::Success, title, text);
                    tell::close(engine, alert, Some(&notice)).await?;
                }
                _ => {}
            }
        }
    }
    // Deleted, or not live any more.
    for alert in known.into_values() {
        tell::close(engine, alert, None).await?;
    }
    *seen = after;
    Ok(())
}

async fn tell_crashing(
    engine: &Engine,
    service: &services::Model,
    row: &deploys::Model,
    container: &str,
) -> Result<()> {
    let title = format!("{} crashes again and again", service.name);
    let mut text = "Docker keeps starting it, but waits longer each time.".to_owned();
    match timeout(LOG_TIMEOUT, last_lines(engine, service, row, container)).await {
        Ok(Ok(lines)) if !lines.is_empty() => {
            text.push_str(" Its last lines:\n");
            text.push_str(&lines.join("\n"));
        }
        Ok(Ok(_)) => text.push_str(" It printed nothing."),
        Ok(Err(error)) => tracing::warn!("the log of {} could not be read: {error}", row.id),
        Err(_) => tracing::warn!("reading the log of {} took too long", row.id),
    }
    let mut notice = tell::notice(engine, RULE, Level::Error, title, text);
    notice.facts.push(Fact { name: "Deploy".to_owned(), value: format!("#{}", row.number) });
    tell::open(engine, service, RULE, &notice).await
}

/// Without the values of the app's env vars, because messages leave the server.
async fn last_lines(
    engine: &Engine,
    service: &services::Model,
    row: &deploys::Model,
    container: &str,
) -> Result<Vec<String>> {
    let env = open_env(&engine.cx, row)?;
    let env = env.into_iter().map(|(name, value)| (name, value.value)).collect();
    let hider = BuildLog::new(mpsc::channel(1).0, &env);
    // Docker's own time, not the one of `cx`.
    let since = SystemClock.now_ms() - LOG_SINCE.as_millis() as i64;
    let host = engine.host(&service.server_id).await?;
    let mut lines = host.logs(container, since, false).await?;
    let mut last = std::collections::VecDeque::new();
    while let Some(line) = lines.try_next().await? {
        if last.len() == LAST_LINES {
            last.pop_front();
        }
        last.push_back(line.text);
    }
    let short = |line: String| hider.hide(&line).chars().take(300).collect();
    Ok(last.into_iter().map(short).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    #[test]
    fn a_few_crashes_at_the_start_are_no_news() {
        let mut seen = Seen::new(0, false, 0);
        assert_eq!(seen.look(2, false, MINUTE), Now::Unsure);
        assert_eq!(seen.look(2, false, 5 * MINUTE), Now::Unsure);
        assert_eq!(seen.look(2, false, 6 * MINUTE), Now::Fine);
        // These come long after the others.
        assert_eq!(seen.look(4, false, 9 * MINUTE), Now::Unsure);
        assert_eq!(seen.look(5, false, 10 * MINUTE), Now::Crashing);
    }

    #[test]
    fn it_stays_a_crash_until_five_quiet_minutes_have_passed() {
        let mut seen = Seen::new(0, false, 0);
        assert_eq!(seen.look(8, true, MINUTE), Now::Crashing);
        assert_eq!(seen.look(8, false, 2 * MINUTE), Now::Crashing);
        assert_eq!(seen.look(9, false, 5 * MINUTE), Now::Crashing);
        assert_eq!(seen.look(9, false, 9 * MINUTE), Now::Crashing);
        assert_eq!(seen.look(9, false, 10 * MINUTE), Now::Fine);
    }

    #[test]
    fn a_new_engine_does_not_blame_old_crashes() {
        let mut seen = Seen::new(40, false, 0);
        assert_eq!(seen.look(40, false, 5 * MINUTE), Now::Fine);
        // But one that waits for its next start is crashing now.
        let mut seen = Seen::new(40, true, 0);
        assert_eq!(seen.look(40, true, 0), Now::Crashing);
    }

    #[test]
    fn docker_counts_from_zero_after_a_reboot() {
        let mut seen = Seen::new(0, false, 0);
        assert_eq!(seen.look(9, false, MINUTE), Now::Crashing);
        assert_eq!(seen.look(1, false, 2 * MINUTE), Now::Unsure);
    }
}
