//! Keeps servers safe: firewall, SSH, Fail2ban, updates and scans of images.
//!
//! The work is done by the shell scripts in this folder, as the administrator of the server. They
//! put a change in place together with the way back, so that nobody is locked out when `engine`,
//! the connection or the server stops in the middle. change.sh says how.
//!
//! What containers may reach is not decided here, and ports that Docker opens go past this firewall.

mod daily;
mod images;
mod parse;
mod script;
mod shell;
mod swarm;

use std::time::Duration;

use anyhow::{Context, anyhow};
use podnest_actions::areas::server_safety::{
    self as area, ChangeServerSafety, LookAtServer, Report, Step,
};
use podnest_core::{Config, Error, OrInternal, Result};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    queue::{self, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use russh::keys::{HashAlg, PrivateKey};
use serde::Deserialize;
use tokio::time::{Instant, sleep};

pub use daily::{order_due, tell};
pub use images::{Holes, SCANNER, Scanner, allow, allow_with, scan_with};
pub(crate) use images::{leave, turn};
pub use shell::Shell;
pub use swarm::let_swarm_in;

use crate::{Engine, servers::SshHost, work::Handler};
use script::Way;

/// sshd is asked once for every user, and apt reads all its lists.
const LOOK_LIMIT: Duration = Duration::from_secs(180);
/// start.sh answers within about 20 seconds.
const ASK_LIMIT: Duration = Duration::from_secs(90);
/// Updates on a slow server.
const CHANGE_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a server may be silent in the middle of a change, such as while Docker starts again.
const SILENCE_LIMIT: Duration = Duration::from_secs(5 * 60);

/// Looks after one server.
pub struct Safety {
    shell: Shell,
    way: Way,
    keep_within: Option<u32>,
}

impl Safety {
    pub fn new(shell: Shell) -> Result<Self> {
        let way = match shell.login() {
            None => Way { here: true, ..Default::default() },
            Some(login) => {
                let key = PrivateKey::from_openssh(login.private_key.expose()).internal()?;
                let key = key.public_key().fingerprint(HashAlg::Sha256).to_string();
                Way { here: false, port: Some(login.port), key: Some(key) }
            }
        };
        Ok(Self { shell, way, keep_within: None })
    }

    /// For tests, which cannot wait 10 minutes.
    #[doc(hidden)]
    pub fn keep_within(self, seconds: u32) -> Self {
        Self { keep_within: Some(seconds), ..self }
    }

    pub async fn report(&self, now_ms: i64) -> Result<Report> {
        let text = self.shell.run(&script::report(&self.way), LOOK_LIMIT).await?;
        Ok(parse::parse(&text, now_ms).context("the report about the server was cut off")?)
    }

    /// Asks the server which new versions there are. `id` is explained at `change`.
    pub async fn refresh(&self, id: &str) -> Result<()> {
        self.finish(&script::refresh(id, &self.way)).await
    }

    /// Makes one change and waits for its end. The error is for the person who asked for it. With
    /// the same `id` it is made only once, so after a crash of `engine` it can be asked for again.
    pub async fn change(&self, id: &str, step: &Step) -> Result<()> {
        self.finish(&script::change(id, &self.way, step, self.keep_within)).await
    }

    async fn finish(&self, script: &str) -> Result<()> {
        let (start, mut answered) = (Instant::now(), Instant::now());
        // Only a server that took the change may be silent for a while.
        let mut started = false;
        while start.elapsed() < CHANGE_LIMIT {
            let said = match self.shell.run(script, ASK_LIMIT).await {
                Ok(said) => said,
                Err(error) if started && answered.elapsed() < SILENCE_LIMIT => {
                    tracing::warn!("the server is silent during a change: {error}");
                    sleep(Duration::from_secs(5)).await;
                    continue;
                }
                Err(error) => return Err(error),
            };
            (started, answered) = (true, Instant::now());
            let (state, log) = said.split_once('\n').unwrap_or((&said, ""));
            match state {
                "running" => {}
                "0" => return Ok(()),
                "64" => {
                    let reason = log.trim().lines().last().unwrap_or_default();
                    return Err(Error::conflict(reason));
                }
                "lost" => {
                    return Err(Error::conflict(
                        "The server stopped in the middle of the change. Look at the server again \
                         to see how it is now.",
                    ));
                }
                code => {
                    tracing::error!("a change to the safety of a server ended with {code}: {log}");
                    let last = log.trim().lines().last().unwrap_or("no reason was given");
                    let last: String = last.chars().filter(|c| !c.is_control()).take(300).collect();
                    return Err(Error::conflict(format!("The server could not do it: {last}")));
                }
            }
        }
        Err(anyhow!("a change to the safety of a server did not end").into())
    }
}

async fn safety(engine: &Engine, server_id: &str) -> Result<Safety> {
    Safety::new(match engine.servers.ssh(server_id).await? {
        Some(host) => Shell::There(host),
        // Whatever its ID is, a server without SSH is Podnest's own.
        None => Shell::Here(engine.host(server_id).await?),
    })
}

/// Signs in once more, over a new connection. One that was open before says nothing about whether
/// the server still lets Podnest in.
pub async fn sign_in_again(host: &SshHost, config: &Config) -> Result<Shell> {
    let fresh = SshHost::new(host.login().clone(), config)?;
    let shell = Shell::There(fresh.into());
    shell.run("true", ASK_LIMIT).await?;
    Ok(shell)
}

/// Makes a report and saves it.
async fn look(engine: &Engine, safety: &Safety, server_id: &str) -> Result<()> {
    let cx = &engine.cx;
    let now = cx.clock.now_ms();
    let report = safety.report(now).await?;
    let tx = cx.db.begin_write().await?;
    area::save(&tx, server_id, &report).await?;
    if let Some(mut daily) = area::daily(&*tx, server_id).await? {
        daily.take(&report);
        area::save_daily(&tx, server_id, &daily).await?;
    }
    // By then it was kept, or it took itself back. If that time is over and it still waits, the server
    // cannot do it, and each look would order the next one at once.
    if let Some(pending) = &report.pending
        && let at = pending.until + 10_000
        && at > now
    {
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(area::group(server_id)))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .filter(jobs::Column::RunAt.gte(pending.until))
            .one(&*tx)
            .await?;
        if waiting.is_none() {
            queue::enqueue(&tx, area::look_job(server_id, false, at)).await?;
        }
    }
    tx.commit().await?;
    tell(engine, server_id, &report).await
}

async fn change(engine: &Engine, server_id: &str, id: &str, step: &Step) -> Result<()> {
    let mut safety = safety(engine, server_id).await?;
    if *step == Step::Keep
        && let Shell::There(host) = &safety.shell
    {
        safety = Safety::new(sign_in_again(host, &engine.config).await?)?;
    }
    let result = safety.change(id, step).await;
    // Also after a failure, because people must see how the server is now.
    let seen = look(engine, &safety, server_id).await;
    result.and(seen)
}

#[derive(Deserialize)]
struct Look {
    refresh: bool,
}

#[derive(Deserialize)]
struct Wanted {
    step: Step,
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: <LookAtServer as podnest_actions::Action>::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let work = async {
                let safety = safety(&engine, &job.server_id).await?;
                let wanted: Look = serde_json::from_value(job.payload.clone()).internal()?;
                if wanted.refresh {
                    safety.refresh(&job.id).await?;
                }
                look(&engine, &safety, &job.server_id).await
            };
            tokio::select! {
                () = stop.cancelled() => Err(Error::conflict("It was stopped.")),
                result = work => result,
            }
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: <ChangeServerSafety as podnest_actions::Action>::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let wanted: Wanted = serde_json::from_value(job.payload.clone()).internal()?;
            // One that was asked for before an update, which has left this out.
            if job.tries <= 1 {
                let report = area::read(engine.cx.db.read(), &job.server_id).await?;
                let needed = wanted.step.needs_feature(&report.unwrap_or_default());
                engine.cx.features.check(&needed)?;
            }
            let work = change(&engine, &job.server_id, &job.id, &wanted.step);
            tokio::select! {
                // The server itself goes on with it.
                () = stop.cancelled() => Err(Error::conflict("It was stopped.")),
                result = work => result,
            }
        }),
    }
}
