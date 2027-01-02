//! Makes backups, restores them, checks them, and deletes the old ones.
//!
//! What should happen is decided in `podnest_actions::areas::backups`. It saves a job, and the
//! handlers here do the work. The data goes straight from the database's own program, through
//! encryption, into the store. Only the encrypted copy of files may wait on this server's disk on the
//! way, see `aside`.

mod alert;
mod aside;
mod call;
mod check_store;
pub mod download;
mod feed;
mod import;
mod inside;
mod keep;
mod left_out;
mod make;
mod own;
mod packed;
mod plain;
mod project;
mod recover;
mod restore;
mod schedule;
mod seal;
pub mod shrunk;
mod upgrade;
pub mod verify;
pub mod with_deploy;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use podnest_actions::areas::backups::{self as area, MAKE, REMOVE, RESTORE};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{backup_stores, backups, services},
    queue::{Job, JobKind},
    sea_orm::EntityTrait,
};
use podnest_integrations::backup_stores::BackupStore;

use self::feed::Limits;
pub use crate::host::BoxRead;
use crate::{
    Engine,
    databases::{self, Databases, OpenDatabase},
    host::Host,
    work::{Every, Handler},
};
pub use recover::{recovery_file, restore_server};
pub(crate) use restore::is_restoring;

inventory::submit! {
    Handler {
        kind: JobKind::Backup,
        name: MAKE,
        run: |engine, job, stop| Box::pin(async move {
            Backups::new(&engine).make(backup_id(&job)?, &stop).await
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Backup,
        name: REMOVE,
        run: |engine, job, _| Box::pin(async move {
            Backups::new(&engine).remove(backup_id(&job)?).await
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Restore,
        name: RESTORE,
        run: |engine, job, stop| Box::pin(async move {
            let before = job.payload["before_id"].as_str();
            let again = job.tries > 1;
            let backups = Backups::new(&engine);
            let into = job.payload["into"].as_str();
            if job.payload[recover::AFTER_LOSS] == true {
                backups.make_empty(backup_id(&job)?, into).await?;
            }
            backups.restore(backup_id(&job)?, before, into, again, &stop).await?;
            if job.payload[recover::AFTER_LOSS] == true && job.payload[recover::RUNS] == true {
                backups.let_run(backup_id(&job)?, into).await?;
            }
            Ok(())
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Restore,
        name: recover::DEPLOY_AGAIN,
        run: |engine, job, _| Box::pin(async move {
            let go_live = job.payload["go_live"].as_array().into_iter().flatten();
            let go_live: Vec<_> = go_live.filter_map(|id| id.as_str().map(str::to_owned)).collect();
            Backups::new(&engine).deploy_again(&go_live).await
        }),
    }
}

inventory::submit! {
    Every {
        name: "backups.schedule",
        seconds: 30,
        run: |engine| Box::pin(async move { Backups::new(&engine).start_due().await }),
    }
}

inventory::submit! {
    Every {
        name: "backups.tidy",
        seconds: 10 * 60,
        run: |engine| Box::pin(async move { Backups::new(&engine).tidy().await }),
    }
}

fn backup_id(job: &Job) -> Result<&str> {
    job.payload["backup_id"].as_str().ok_or_else(|| Error::not_found("backup"))
}

const PATIENCE: Duration = Duration::from_secs(180);
/// Then a backup of files fails, because an app that is offline for longer is worse.
const LONGEST_REST: Duration = Duration::from_secs(60 * 60);
/// A network disk can hang, and without the size a backup only takes more room.
const LONGEST_COUNT: Duration = Duration::from_secs(5 * 60);

/// For making, checking or loading a backup.
const LIMITS: Limits =
    Limits { still: Duration::from_secs(15 * 60), longest: Duration::from_secs(12 * 3600) };

/// Everything that is done with backups.
pub struct Backups<'a> {
    engine: &'a Engine,
    longest_rest: Duration,
    limits: Limits,
    /// A copy may wait on the disk of this server for its way to a place elsewhere if the disk stays
    /// below this percent with it. Without a number, the rules for making room decide.
    aside_below: Option<u64>,
    longest_count: Duration,
    /// How long a database may take until it answers.
    patience: Duration,
}

/// A database that runs, with the server it is on.
pub struct Source {
    pub host: Arc<dyn Host>,
    pub database: OpenDatabase,
}

impl<'a> Backups<'a> {
    pub fn new(engine: &'a Engine) -> Self {
        Self {
            engine,
            longest_rest: LONGEST_REST,
            limits: LIMITS,
            aside_below: None,
            longest_count: LONGEST_COUNT,
            patience: PATIENCE,
        }
    }

    /// An app or project may be offline for this long while its files are copied.
    pub fn resting_at_most(self, longest_rest: Duration) -> Self {
        Self { longest_rest, ..self }
    }

    /// As if the disk of this server had no room for a copy that waits.
    pub fn nothing_aside(self) -> Self {
        self.aside_below(0)
    }

    /// A copy may wait on this server while its disk is less full than this.
    pub fn aside_below(self, percent: u64) -> Self {
        Self { aside_below: Some(percent), ..self }
    }

    /// For a place elsewhere, nobody waits longer than this to learn how large the files are.
    pub fn counting_at_most(self, longest_count: Duration) -> Self {
        Self { longest_count, ..self }
    }

    /// Work on a backup ends after nothing moved for this long.
    pub fn still_at_most(self, still: Duration) -> Self {
        Self { limits: Limits { still, ..self.limits }, ..self }
    }

    /// A database that does not answer after this long does not start.
    pub fn waiting_at_most(self, patience: Duration) -> Self {
        Self { patience, ..self }
    }

    /// Work on a backup ends after this long, even if it moves.
    pub fn busy_at_most(self, longest: Duration) -> Self {
        Self { limits: Limits { longest, ..self.limits }, ..self }
    }

    /// The data of a finished backup, opened again. **Read it to the end:** if the file was cut off
    /// or changed, the last read fails.
    pub async fn read(&self, backup_id: &str) -> Result<BoxRead> {
        let row = self.find(backup_id).await?;
        let name = row.location.as_deref().ok_or_else(|| Error::not_found("backup"))?;
        let file = self.store(&row.store_id).await?.get(name).await?;
        seal::open(&self.engine.cx.secrets, backup_id, file).await
    }

    /// The empty database that a backup is loaded into, on a server that has nothing yet.
    async fn make_empty(&self, backup_id: &str, into: Option<&str>) -> Result<()> {
        let id = self.goes_to(backup_id, into).await?;
        if project::has_files(&self.service(&id).await?) {
            // Its volumes are made when they are filled.
            return Ok(());
        }
        self.databases(&id).await?.0.apply(&id).await
    }

    /// The service that a restore is for.
    async fn goes_to(&self, backup_id: &str, into: Option<&str>) -> Result<String> {
        let own = match into {
            Some(id) => Some(id.to_owned()),
            None => self.find(backup_id).await?.service_id,
        };
        own.ok_or_else(|| Error::not_found("service"))
    }

    async fn find(&self, id: &str) -> Result<backups::Model> {
        let row = backups::Entity::find_by_id(id).one(self.engine.cx.db.read()).await?;
        row.ok_or_else(|| Error::not_found("backup"))
    }

    async fn store(&self, id: &str) -> Result<Box<dyn BackupStore>> {
        let cx = &self.engine.cx;
        let row = backup_stores::Entity::find_by_id(id).one(cx.db.read()).await?;
        let row = row.context("a backup without its store")?;
        area::open(cx.db.read(), &cx.secrets, &row).await
    }

    async fn databases(&self, service_id: &str) -> Result<(Databases, Arc<dyn Host>)> {
        let cx = &self.engine.cx;
        let service = services::Entity::find_by_id(service_id).one(cx.db.read()).await?;
        let service = service.ok_or_else(|| Error::not_found("database"))?;
        let host = self.engine.host(&service.server_id).await?;
        let shell = databases::shell(self.engine, &service.server_id, host.clone()).await?;
        let databases = Databases::new(cx.db.clone(), cx.secrets.clone(), host.clone());
        let mut databases = databases.with_shell(shell);
        databases.patience = self.patience;
        Ok((databases, host))
    }

    /// The database of a service. Fails if it does not run.
    pub async fn source(&self, service_id: &str) -> Result<Source> {
        let (databases, host) = self.databases(service_id).await?;
        let database = databases.open(service_id).await?;
        let state = host.state(&database.spec.name).await?;
        if state.is_none_or(|state| !state.running) {
            return Err(Error::conflict("The database does not run."));
        }
        Ok(Source { host, database })
    }
}

impl Source {
    /// What a program said, without the password.
    fn clean(&self, text: &str) -> String {
        let password = self.database.spec.password.expose();
        let text = text.trim();
        if password.is_empty() { text.to_owned() } else { text.replace(password, "***") }
    }
}
