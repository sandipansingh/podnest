//! Holds a push back until the tests of its commit passed at the Git host, if the app wants that.
//!
//! The job of the push looks again and again. Each time it first asks for the newest commit, so a
//! newer push takes the place of the one that waits. It keeps looking after a failed test too,
//! because people let failed tests run once more.

use podnest_actions::areas::{
    deploy_waits::{Held, HeldState, LOOKS_MS, NONE_AFTER_MS, Test, held, rule, save_held},
    git::{PushJob, enqueue},
    services::{Found, SourceSpec},
};
use podnest_core::{Error, Result};
use podnest_integrations::git::{CommitTest, TestState};

use super::host;
use crate::{Engine, build::Commit};

/// How many tests are named as the reason.
const MOST_NAMES: usize = 10;

/// GitHub allows 5,000 questions an hour for all repositories together, and one look needs up to 10.
fn wait_ms(waited_ms: i64) -> i64 {
    match waited_ms / 60_000 {
        ..5 => 20_000,
        5..20 => 30_000,
        _ => 60_000,
    }
}

/// Whether this commit is held back already, so that the rest was decided before.
pub async fn is_held(engine: &Engine, service_id: &str, commit: &str) -> Result<bool> {
    let held = held(engine.cx.db.read(), service_id).await?;
    Ok(held.is_some_and(|held| held.commit == commit))
}

/// What waits is over if the host names another commit as the newest one.
pub async fn forget_older(engine: &Engine, service_id: &str, newest: &str) -> Result<()> {
    match is_held(engine, service_id, newest).await? {
        true => Ok(()),
        false => save_held(&engine.cx, service_id, None).await,
    }
}

/// Whether the commit may be deployed now. If not, it is saved why, and Podnest looks again later.
pub async fn may_deploy(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    push: &PushJob,
    commit: &Commit,
) -> Result<bool> {
    let (cx, id) = (&engine.cx, &found.service.id);
    let Some(rule) = rule(cx.db.read(), id).await? else { return Ok(true) };
    let now = cx.clock.now_ms();
    let before = held(cx.db.read(), id).await?.filter(|held| held.commit == commit.id);
    let since = before.as_ref().map_or(now, |held| held.since);
    let waited = now - since;

    let (state, tests, problem) = match tests(engine, found, source, &commit.id).await {
        Err(error) => (HeldState::Unknown, vec![], Some(error.public_message())),
        Ok(tests) => {
            let of = |state| tests.iter().filter(move |test| test.state == state);
            let named = |tests: &mut dyn Iterator<Item = &CommitTest>| -> Vec<Test> {
                let test =
                    |test: &CommitTest| Test { name: test.name.clone(), url: test.url.clone() };
                tests.take(MOST_NAMES).map(test).collect()
            };
            let failed = named(&mut of(TestState::Failed));
            let running = named(&mut of(TestState::Running));
            if !failed.is_empty() {
                (HeldState::Failed, failed, None)
            } else if !running.is_empty() {
                (HeldState::Running, running, None)
            } else if !tests.is_empty() || (rule.without_tests && waited >= NONE_AFTER_MS) {
                save_held(cx, id, None).await?;
                return Ok(true);
            } else if waited < NONE_AFTER_MS {
                // They appear some seconds after the push.
                (HeldState::Running, vec![], None)
            } else {
                (HeldState::NoTests, vec![], None)
            }
        }
    };

    let until = since + LOOKS_MS;
    let goes_on = now < until;
    let message = match (&push.commit, &push.message) {
        (Some(pushed), Some(message)) if *pushed == commit.id => Some(message.clone()),
        _ => before.and_then(|held| held.message),
    };
    let held = Held {
        commit: commit.id.clone(),
        message,
        since,
        state,
        tests,
        problem,
        until: goes_on.then_some(until),
    };
    save_held(cx, id, Some(&held)).await?;
    if goes_on {
        // A newer push that waits already goes first. See `enqueue`.
        let again = PushJob { tries: push.tries.max(1), ..push.clone() };
        let tx = cx.db.begin_write().await?;
        enqueue(&tx, &found.service.server_id, &again, now + wait_ms(waited)).await?;
        tx.commit().await?;
    }
    Ok(false)
}

async fn tests(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    commit: &str,
) -> Result<Vec<CommitTest>> {
    let (Some(connection), Some(repo)) = (&source.connection_id, &source.repo) else {
        return Err(Error::conflict(
            "Podnest can only read the tests through a GitHub connection.",
        ));
    };
    host(engine, &found.place.project.team_id, connection).await?.tests(repo, commit).await
}
