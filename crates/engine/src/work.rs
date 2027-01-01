//! Takes jobs from the queue and gives them to their handlers.
//!
//! A handler is registered next to its code, so there is no list to edit:
//!
//! ```ignore
//! inventory::submit! {
//!     Handler { kind: JobKind::Backup, name: "backup", run: |engine, job, stop| Box::pin(…) }
//! }
//! ```
//!
//! A job names its handler in `payload["handler"]`. `Every` is for small checks that repeat.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::anyhow;
use futures_util::future::BoxFuture;
use podnest_actions::areas::deploys::turns;
use podnest_core::{Error, Result};
use podnest_db::{
    entities::servers,
    queue::{self, Beside, HEARTBEAT_EVERY, Job, JobKind},
    sea_orm::{EntityTrait, Iterable},
};
use tokio::{
    task::JoinSet,
    time::{Instant, interval_at},
};
use tokio_util::sync::CancellationToken;

use crate::{Engine, repair};

/// Works on one job. When `stop` is canceled, the job was canceled or given to another worker: end
/// soon and change nothing more. An error becomes the job's `error`.
///
/// After a crash a job runs once more, so it must be able to start again from the beginning.
pub struct Handler {
    pub kind: JobKind,
    pub name: &'static str,
    pub run: fn(Arc<Engine>, Job, CancellationToken) -> BoxFuture<'static, Result<()>>,
}

/// Runs when engine starts and then again and again, never twice at once.
pub struct Every {
    pub name: &'static str,
    pub seconds: u64,
    pub run: fn(Arc<Engine>) -> BoxFuture<'static, Result<()>>,
}

inventory::collect!(Handler);
inventory::collect!(Every);

/// Does the work of one engine. Clones share it.
#[derive(Clone)]
pub struct Work(Arc<Inner>);

struct Inner {
    engine: Arc<Engine>,
    tasks: Mutex<JoinSet<()>>,
    /// When each check is due again. One that runs is not in it.
    checks: Mutex<HashMap<&'static str, Instant>>,
}

impl Work {
    pub fn new(engine: Arc<Engine>) -> Self {
        let now = Instant::now();
        let checks = inventory::iter::<Every>.into_iter().map(|check| (check.name, now)).collect();
        Self(Arc::new(Inner { engine, tasks: Mutex::default(), checks: Mutex::new(checks) }))
    }

    /// Starts the jobs and checks that are due. It does not wait for them.
    // Boxed, because a finished job looks for the next one, which would make the type endless.
    pub fn look(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.look_once())
    }

    async fn look_once(&self) -> Result<()> {
        self.start_checks();
        let engine = &self.0.engine;
        for server in servers::Entity::find().all(engine.cx.db.read()).await? {
            for kind in JobKind::iter() {
                let at_once = at_once(kind, server.builds_at_once);
                let (cx, id) = (&engine.cx, &server.id);
                if kind == JobKind::Deploy && !repair::may_build(engine, id).await? {
                    continue;
                }
                let beside = match kind {
                    JobKind::Deploy => {
                        let checking = engine.checking.all();
                        turns::beside(cx.db.read(), id, at_once as usize, &checking).await?
                    }
                    _ => Beside::default(),
                };
                let (clock, worker) = (&*cx.clock, &engine.worker);
                while let Some(job) =
                    queue::claim_beside(&cx.db, clock, worker, id, kind, at_once, &beside).await?
                {
                    let work = self.clone();
                    self.spawn(async move { work.finish(job).await });
                }
            }
        }
        Ok(())
    }

    /// Ends everything at once, like a crash does. For tests.
    #[doc(hidden)]
    pub fn kill(&self) {
        self.tasks().abort_all();
    }

    fn tasks(&self) -> MutexGuard<'_, JoinSet<()>> {
        self.0.tasks.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks();
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    fn start_checks(&self) {
        for check in inventory::iter::<Every> {
            let mut checks = self.0.checks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if checks.get(check.name).is_none_or(|due| *due > Instant::now()) {
                continue;
            }
            checks.remove(check.name);
            drop(checks);
            let work = self.clone();
            self.spawn(async move {
                // Its own task, so that a panic does not end the check for good. The set ends it
                // together with this one.
                let mut running = JoinSet::new();
                running.spawn((check.run)(work.0.engine.clone()));
                match running.join_next().await {
                    None | Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(error))) => tracing::error!("the check {}: {error}", check.name),
                    Some(Err(error)) => {
                        tracing::error!("the check {} crashed: {error}", check.name)
                    }
                }
                let due = Instant::now() + Duration::from_secs(check.seconds);
                let checks = &work.0.checks;
                checks.lock().unwrap_or_else(|p| p.into_inner()).insert(check.name, due);
            });
        }
    }

    /// Runs a claimed job to its end.
    async fn finish(self, job: Job) {
        let engine = &self.0.engine;
        let (cx, id, tries, kind) = (&engine.cx, job.id.clone(), job.tries, job.kind);
        let stop = CancellationToken::new();
        let what = format!("{} ({:?} {})", job.id, job.kind, job.payload["handler"]);
        let mut running = JoinSet::new();
        match handler(&job) {
            Some(handler) => running.spawn((handler.run)(engine.clone(), job, stop.clone())),
            None => running.spawn(async { Err(anyhow!("no part of engine does this").into()) }),
        };
        let mut heartbeat = interval_at(Instant::now() + HEARTBEAT_EVERY, HEARTBEAT_EVERY);
        let result = loop {
            tokio::select! {
                result = running.join_next() => break result,
                _ = heartbeat.tick() => {
                    match queue::heartbeat(&cx.db, &*cx.clock, &id, &engine.worker, tries).await {
                        Ok(true) => {}
                        Ok(false) => stop.cancel(),
                        Err(error) => tracing::warn!("no heartbeat for {what}: {error}"),
                    }
                }
            }
        };
        let error = match result {
            None | Some(Ok(Ok(()))) => None,
            Some(Ok(Err(error))) => {
                // A database repeats rows of its data in its errors.
                let holds_data = matches!(
                    kind,
                    JobKind::Backup | JobKind::Restore | JobKind::Verify | JobKind::Upgrade
                );
                if holds_data && !matches!(error, Error::Internal(_)) {
                    tracing::error!("{what} failed. The dashboard says why.");
                } else {
                    tracing::error!("{what} failed: {error}");
                }
                Some(error.public_message())
            }
            Some(Err(crash)) => {
                tracing::error!("{what} crashed: {crash}");
                Some("Something went wrong. The details are in Podnest's log.".to_owned())
            }
        };
        if let Err(error) =
            queue::finish(&cx.db, &*cx.clock, &id, &engine.worker, tries, error).await
        {
            tracing::error!("the end of {what} could not be saved: {error}");
        }
        // The next one of its group can start now.
        if let Err(error) = self.look().await {
            tracing::error!("could not look for jobs: {error}");
        }
    }
}

fn handler(job: &Job) -> Option<&'static Handler> {
    let name = job.payload["handler"].as_str()?;
    inventory::iter::<Handler>
        .into_iter()
        .find(|handler| handler.kind == job.kind && handler.name == name)
}

/// How many jobs of a kind may run on one server.
fn at_once(kind: JobKind, builds: i64) -> u32 {
    match kind {
        JobKind::Deploy => builds.try_into().unwrap_or(1).max(1),
        JobKind::Restore | JobKind::Verify | JobKind::Purge => 1,
        // An upgrade can take hours. A team has only one of them at a time on a server.
        JobKind::Backup | JobKind::Update | JobKind::Upgrade => 2,
        JobKind::Switch | JobKind::Check => 4,
        // Each has a short time in all. One team can have 3 of them, see `may_wake`.
        JobKind::Wake => 4,
        // Mostly they wait for an app, and some for hours. They must not hold up the others.
        JobKind::Cron => 20,
        // Like those. A team has only a few at once.
        JobKind::Command => 20,
        // Each sandbox does one thing at a time, and there are 50 at most. The rest is for stopping.
        JobKind::Sandbox => 60,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn each_job_has_one_handler() {
        let mut seen = HashSet::new();
        for handler in inventory::iter::<Handler> {
            assert!(seen.insert((handler.kind, handler.name)), "{} is there twice", handler.name);
        }
        for (kind, name) in [
            (JobKind::Deploy, "deploy"),
            (JobKind::Switch, "switch"),
            (JobKind::Switch, "rollback"),
            (JobKind::Switch, "sleep"),
            (JobKind::Switch, "power"),
            (JobKind::Wake, "wake"),
            (JobKind::Wake, podnest_actions::areas::app_sleep::WAKE),
            (JobKind::Update, "repair"),
            (JobKind::Update, "routes.apply"),
            (JobKind::Check, "servers.check"),
            (JobKind::Check, podnest_actions::areas::servers::cloud::REMOVE),
        ] {
            assert!(seen.contains(&(kind, name)), "nobody does {name}");
        }
    }

    #[test]
    fn each_check_has_its_own_name() {
        let mut seen = HashSet::new();
        for check in inventory::iter::<Every> {
            assert!(seen.insert(check.name) && check.seconds > 0, "{}", check.name);
        }
    }
}
