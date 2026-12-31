//! What a deploy does with the app's database, and going back to an earlier version together with it.
//!
//! Podnest never moves a database back by itself, because that would delete new data. It only notes
//! with every deploy which database the app uses and what its structure was, and saves a copy first
//! if the person wants that.

use std::time::Duration;

use futures_util::TryStreamExt;
use podnest_actions::areas::{
    backups::{GO_BACK, Mark, save_before_deploy},
    deploys::{DeployEnv, open_env},
    notifications,
    services::{AppSettings, Found},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{backups, deploys, services},
    kinds::{BackupState, ServiceKind},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    },
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use sha2::{Digest, Sha256};
use tokio::time::sleep;
use tokio_util::{io::ReaderStream, sync::CancellationToken};

use super::{Backups, Source};
use crate::{
    Engine,
    databases::{self, Databases},
    deploy::{self, BeforeCommand},
    host::Host,
    work::Handler,
};

const ASK_EVERY: Duration = Duration::from_millis(500);
const STOP: Duration = Duration::from_secs(10);

inventory::submit! {
    Handler {
        kind: JobKind::Restore,
        name: GO_BACK,
        run: |engine, job, stop| Box::pin(async move {
            Way::read(&engine, &job)?.go(&stop).await
        }),
    }
}

// Such a command prepares the database, so it always gets a copy if there is a place for one.
inventory::submit! {
    BeforeCommand {
        name: "backup",
        run: |engine, deploy, stop| Box::pin(before(engine, &deploy.id, true, stop)),
    }
}

/// Call this right before the new version of an app starts, or right before a command that prepares
/// its database, and then with `always`. It returns a line for the log.
///
/// It fails only if the person wants a copy of the database before each deploy, and none can be
/// made. After an interruption it can be called again, and keeps what the first try saved: by now
/// the new version may have changed the database.
pub async fn before(
    engine: &Engine,
    deploy_id: &str,
    always: bool,
    stop: &CancellationToken,
) -> Result<Option<String>> {
    let row = deploy::find(engine, deploy_id).await?;
    let wanted = AppSettings::read(&row.settings.0)?.save_database;
    let found = Found::find_active(engine.cx.db.read(), &row.service_id).await?;
    let env = open_env(&engine.cx, &row)?;
    let Some(database) = database_of(engine, &found, &env).await? else { return Ok(None) };
    if row.schema_before.is_none() {
        let structure = structure(engine, &database.id).await;
        let mark = Mark { database: database.id.clone(), structure }.write();
        let change = deploys::ActiveModel { schema_before: Set(Some(mark)), ..Default::default() };
        save(engine, deploy_id, change).await?;
    }
    if !wanted && !always {
        return Ok(None);
    }
    let name = &database.name;
    if let Some(id) = &row.database_backup_id
        && backup_state(engine, id).await? == Some(BackupState::Done)
    {
        // Saved before the command of this deploy, or before an interruption.
        return Ok(None);
    }
    let made = async {
        let id = match &row.database_backup_id {
            Some(id) => Some(id.clone()),
            None => start_copy(engine, deploy_id, &database.id).await?,
        };
        let Some(id) = id else {
            return Err(Error::conflict(
                "Podnest does not know where to keep it. Make a backup plan for the database.",
            ));
        };
        wait_for(engine, &id, stop).await
    };
    match made.await {
        Ok(()) => Ok(Some(format!("Saved a copy of {name}"))),
        Err(error) if wanted => Err(Error::conflict(format!(
            "{name} could not be saved first, so the new version was not started: {}",
            error.public_message()
        ))),
        Err(error) => Ok(Some(format!("No copy of {name} was saved: {}", error.public_message()))),
    }
}

/// Call this after the new version was checked, also if it did not pass: it may have changed the
/// database anyway. A problem here is never the deploy's problem.
pub async fn after(engine: &Engine, deploy_id: &str) {
    let note = async {
        let row = deploy::find(engine, deploy_id).await?;
        let Some(mark) = row.schema_before.as_deref().and_then(Mark::read) else { return Ok(()) };
        let structure = structure(engine, &mark.database).await;
        let mark = Mark { structure, ..mark }.write();
        let change = deploys::ActiveModel { schema_after: Set(Some(mark)), ..Default::default() };
        save(engine, deploy_id, change).await
    };
    if let Err(error) = note.await {
        tracing::warn!("the database of {deploy_id} was not looked at: {error}");
    }
}

/// The database in the same environment that the app's env vars name. If there are several, one that
/// has a structure counts more than a cache, and `DATABASE_URL` counts more than other names.
async fn database_of(
    engine: &Engine,
    found: &Found,
    env: &DeployEnv,
) -> Result<Option<services::Model>> {
    let db = engine.cx.db.read();
    let all = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&found.service.environment_id))
        .filter(services::Column::Kind.eq(ServiceKind::Database))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id)
        .all(db)
        .await?;
    let mut best = None;
    for service in all {
        let named: Vec<_> = env
            .iter()
            .filter(|(_, value)| names(value.value.expose(), &service.slug))
            .map(|(name, _)| name.as_str())
            .collect();
        if named.is_empty() {
            continue;
        }
        let host = engine.host(&service.server_id).await?;
        let databases = Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host);
        let open = databases.open(&service.id).await?;
        let has_structure = open.engine.structure(&open.spec).is_some();
        let points = (has_structure, named.contains(&"DATABASE_URL"));
        if best.as_ref().is_none_or(|(most, _)| points > *most) {
            best = Some((points, service));
        }
    }
    Ok(best.map(|(_, service)| service))
}

/// Whether a value, such as an address, has this host name in it as a whole word.
fn names(value: &str, slug: &str) -> bool {
    value
        .split(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
        .any(|word| word.eq_ignore_ascii_case(slug))
}

/// A fingerprint of a database's structure. Empty if it has none, or if it cannot be read now.
async fn structure(engine: &Engine, database_id: &str) -> Option<String> {
    let read = async {
        let source = Backups::new(engine).source(database_id).await?;
        source.structure().await
    };
    read.await.unwrap_or_else(|error| {
        tracing::warn!("the structure of {database_id} could not be read: {error}");
        None
    })
}

impl Source {
    async fn structure(&self) -> Result<Option<String>> {
        let spec = &self.database.spec;
        let Some(command) = self.database.engine.structure(spec) else { return Ok(None) };
        let text = self.host.exec_stream(&spec.name, &command, None).await?;
        let failed = |error: std::io::Error| Error::conflict(self.clean(&error.to_string()));
        let digest = ReaderStream::new(text).try_fold(Sha256::new(), async |mut digest, part| {
            digest.update(&part);
            Ok(digest)
        });
        let digest = digest.await.map_err(failed)?.finalize();
        Ok(Some(digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect()))
    }
}

async fn save(engine: &Engine, id: &str, mut change: deploys::ActiveModel) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    change.id = Set(id.to_owned());
    change.update(&*tx).await?;
    tx.commit().await
}

async fn start_copy(engine: &Engine, deploy_id: &str, database_id: &str) -> Result<Option<String>> {
    let tx = engine.cx.db.begin_write().await?;
    let id = save_before_deploy(&engine.cx, &tx, database_id).await?;
    if id.is_some() {
        deploys::ActiveModel {
            id: Set(deploy_id.to_owned()),
            database_backup_id: Set(id.clone()),
            ..Default::default()
        }
        .update(&*tx)
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}

async fn backup_state(engine: &Engine, id: &str) -> Result<Option<BackupState>> {
    let row = backups::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
    Ok(row.map(|row| row.state))
}

/// Another job makes the copy, in line with everything else that happens to the database.
async fn wait_for(engine: &Engine, backup_id: &str, stop: &CancellationToken) -> Result<()> {
    loop {
        match backup_state(engine, backup_id).await? {
            Some(BackupState::Done) => return Ok(()),
            Some(BackupState::Queued | BackupState::Running) => {}
            Some(BackupState::Failed) | None => {
                return Err(Error::conflict("The backup failed. Its page shows the reason."));
            }
        }
        tokio::select! {
            () = sleep(ASK_EVERY) => {}
            () = stop.cancelled() => return Err(Error::conflict("The deploy was stopped.")),
        }
    }
}

/// One way back, as the job says it.
struct Way<'a> {
    engine: &'a Engine,
    service_id: &'a str,
    deploy_id: &'a str,
    backup_id: &'a str,
    before_id: &'a str,
}

impl<'a> Way<'a> {
    fn read(engine: &'a Engine, job: &'a Job) -> Result<Self> {
        let get = |name: &str| {
            job.payload[name].as_str().ok_or_else(|| Error::not_found(name.replace("_id", "")))
        };
        Ok(Self {
            engine,
            service_id: get("service_id")?,
            deploy_id: get("deploy_id")?,
            backup_id: get("backup_id")?,
            before_id: get("before_id")?,
        })
    }

    /// Restores the copy and makes the earlier version live. If anything fails, the newer version
    /// goes on with the data it had, and the team is told.
    async fn go(&self, stop: &CancellationToken) -> Result<()> {
        let found = Found::find_active(self.engine.cx.db.read(), self.service_id).await?;
        if found.service.live_deploy_id.as_deref() == Some(self.deploy_id) {
            // Interrupted right after the end.
            return Ok(());
        }
        let host = self.engine.host(&found.service.server_id).await?;
        let done = self.try_go(&*host, stop).await;
        let Err(error) = done else { return Ok(()) };
        if let Err(error) = self.start_live(&found).await {
            // Repair tries it again every minute.
            tracing::error!("{} does not start again: {error}", self.service_id);
        }
        if let Err(error) = self.write_down(&error).await {
            tracing::error!("the log does not say why {} failed: {error}", self.deploy_id);
        }
        if let Err(error) = self.tell(&found, &error).await {
            tracing::error!("the team was not told about {}: {error}", self.service_id);
        }
        Err(error)
    }

    async fn try_go(&self, host: &dyn Host, stop: &CancellationToken) -> Result<()> {
        // No version may write while the data changes. A newer one could even change the structure
        // again when it starts, so repair leaves this app alone until the job is over.
        for state in host.list().await? {
            let own = state.labels.get(deploy::SERVICE).is_some_and(|id| id == self.service_id);
            if own && (state.running || state.restarting) {
                host.stop(&state.id, STOP).await?;
            }
        }
        let backups = Backups::new(self.engine);
        backups.restore(self.backup_id, Some(self.before_id), false, stop).await?;
        let Err(error) = deploy::rollback(self.engine, self.service_id, self.deploy_id).await
        else {
            return Ok(());
        };
        let reason = error.public_message();
        host.stop(self.deploy_id, STOP).await.ok();
        let back = async {
            let row = backups.find(self.before_id).await?;
            let database = row.service_id.as_deref().unwrap_or_default();
            let _held = databases::hold(database).await;
            let source = backups.source(database).await?;
            source.load(backups.read(self.before_id).await?).await
        };
        Err(Error::conflict(match back.await {
            Ok(()) => format!(
                "The earlier version does not start, so nothing was changed. The database has its \
                 newest data again. {reason}"
            ),
            Err(error) => format!(
                "The earlier version does not start, and the newest data could not be put back: {} \
                 It is still saved as a backup, so restore that one. {reason}",
                error.public_message()
            ),
        }))
    }

    async fn start_live(&self, found: &Found) -> Result<()> {
        let Some(live) = &found.service.live_deploy_id else { return Ok(()) };
        let row = deploy::find(self.engine, live).await?;
        deploy::start(self.engine, found, &row).await
    }

    /// The page of the deploy sends people to its log for the reason.
    async fn write_down(&self, error: &Error) -> Result<()> {
        let row = deploy::find(self.engine, self.deploy_id).await?;
        let hidden = deploy::values(&open_env(&self.engine.cx, &row)?);
        let log = deploy::log::Writer::start(self.engine, self.deploy_id, &hidden).await?;
        let reason = log.hide(&error.public_message());
        log.say(&format!("Going back with the database failed: {reason}")).await;
        log.finish().await;
        Ok(())
    }

    /// Without the reason, because that can repeat what the app or the database printed.
    async fn tell(&self, found: &Found, error: &Error) -> Result<()> {
        tracing::warn!("{} could not go back: {error}", self.service_id);
        let cx = &self.engine.cx;
        let notice = Notice {
            event: "deploy.rollback_failed".to_owned(),
            level: Level::Error,
            title: format!("{} could not go back with its database", found.service.name),
            text: "The version from before is live again. The log of the earlier deploy says why."
                .to_owned(),
            facts: vec![Fact { name: "Project".into(), value: found.place.project.name.clone() }],
            url: None,
            at_ms: cx.clock.now_ms(),
        };
        let tx = cx.db.begin_write().await?;
        notifications::send(&tx, &*cx.clock, &found.place.project.team_id, &notice).await?;
        tx.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_is_found_by_its_whole_name() {
        for value in [
            "postgres://shop:p%40ss@shop-db:5432/shop",
            "shop-db",
            "host=shop-db port=5432",
            "SHOP-DB:3306",
        ] {
            assert!(names(value, "shop-db"), "{value}");
        }
        for value in
            ["postgres://x@old-shop-db:5432/a", "shop-db-2", "shop", "", "shop-db.example.com"]
        {
            assert!(!names(value, "shop-db"), "{value}");
        }
    }
}
