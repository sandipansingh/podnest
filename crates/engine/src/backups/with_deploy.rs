//! What a deploy does with the app's database, and going back to an earlier version together with it.
//!
//! Podnest never moves a database back by itself, because that would delete new data. It only notes
//! with every deploy which database the app uses and what its structure was, and saves a copy first
//! if the person wants that.

use std::time::Duration;

use futures_util::TryStreamExt;
use podnest_actions::areas::{
    app_sleep::is_asleep,
    backups::{GO_BACK, Mark, is_going_back, is_held_back, moment, save_before_deploy, ways_back},
    databases::folders,
    deploys::{DeployEnv, is_stopped, open_env, set_stopped},
    notifications,
    services::{AppSettings, Found},
    volumes,
};
use podnest_core::{Error, OrInternal, Result, created_at_ms};
use podnest_db::{
    WriteTx,
    entities::{backups, deploys, jobs, services},
    kinds::{BackupState, JobState, ServiceKind, VolumeKind},
    queue::JobKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::sleep;
use tokio_util::{io::ReaderStream, sync::CancellationToken};

use super::{Backups, Source, restore::sentence};
use crate::{
    Engine, commands, compose,
    databases::{self, Databases},
    deploy::{self, BeforeCommand},
    host::Host,
    work::Handler,
};

const ASK_EVERY: Duration = Duration::from_millis(500);

inventory::submit! {
    Handler {
        kind: JobKind::Restore,
        name: GO_BACK,
        run: |engine, job, stop| Box::pin(async move {
            Way::read(&engine, &job.id, &job.payload, job.tries)?.go(&stop).await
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

/// The database in the same environment that the app's env vars name, or whose folder the app has. If
/// there are several, one that has a structure counts more than a cache. After that see `closeness`.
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
    let mounts = volumes::of(db, &found.service.id).await?;
    let has_folder = |id: &str| {
        mounts.iter().any(|mount| {
            mount.kind == VolumeKind::Database && mount.marker_id.as_deref() == Some(id)
        })
    };
    let env: Vec<_> =
        env.iter().map(|(name, value)| (name.as_str(), value.value.expose())).collect();
    let mut best = None;
    for service in all {
        let folder = has_folder(&service.id);
        if !folder && closeness(&env, &service.slug, None).is_none() {
            continue;
        }
        let host = engine.host(&service.server_id).await?;
        let databases = Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host);
        let open = databases.open(&service.id).await?;
        let file = if folder {
            let url = open.engine.url(&open.spec);
            let folders = folders(db, &service.id, url.expose()).await?;
            folders.into_iter().find(|one| one.service_id == found.service.id).map(|one| one.file)
        } else {
            None
        };
        let Some(close) = closeness(&env, &service.slug, file.as_deref()) else { continue };
        let points = (open.engine.structure(&open.spec).is_some(), close);
        if best.as_ref().is_none_or(|(most, _)| points > *most) {
            best = Some((points, service));
        }
    }
    Ok(best.map(|(_, service)| service))
}

/// How sure it is that a database is the main one of an app: `DATABASE_URL` names it, or the file as
/// the app sees it, then any other env var names it, and last the app only has its folder. Empty if
/// the app does not use it.
fn closeness(env: &[(&str, &str)], slug: &str, file: Option<&str>) -> Option<u8> {
    let main = |value: &str| names(value, slug) || file.is_some_and(|file| value.contains(file));
    if env.iter().any(|(name, value)| *name == "DATABASE_URL" && main(value)) {
        Some(2)
    } else if env.iter().any(|(_, value)| names(value, slug)) {
        Some(1)
    } else {
        file.map(|_| 0)
    }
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

/// Why the version before may not go live again by itself after this deploy. `None` if it may.
///
/// Many versions prepare the database when they start, or later while they run. So this looks at how
/// it is now, not at what was noted right after the deploy.
pub(crate) async fn keeps_from_undo(
    engine: &Engine,
    row: &deploys::Model,
    old: &deploys::Model,
) -> Result<Option<&'static str>> {
    let Some(before) = row.schema_before.as_deref().and_then(Mark::read) else {
        let prepares = AppSettings::read(&row.settings.0)?.before_live_command.is_some();
        return Ok(prepares.then_some(
            "its command before going live may have changed data that Podnest does not know",
        ));
    };
    let used = old.schema_after.as_deref().or(old.schema_before.as_deref()).and_then(Mark::read);
    if used.is_some_and(|used| used.database != before.database) {
        return Ok(Some("the version before used another database"));
    }
    let now = match Backups::new(engine).source(&before.database).await {
        Ok(source) => source.structure().await,
        Err(error) => Err(error),
    };
    Ok(match (now, before.structure) {
        // This kind of database has none.
        (Ok(None), None) => None,
        (Ok(Some(now)), Some(before)) if now == before => None,
        (Ok(Some(_)), Some(_)) => Some("the structure of its database has changed since then"),
        _ => Some("Podnest cannot tell whether its database has changed"),
    })
}

impl Source {
    async fn structure(&self) -> Result<Option<String>> {
        let spec = &self.database.spec;
        let Some(command) = self.database.engine.structure(spec) else { return Ok(None) };
        let text = self.host.exec_stream_with(&spec.name, &command, None).await?;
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

/// Waits while the app is taken back together with its database.
pub async fn wait_while_going_back(engine: &Engine, service_id: &str) -> Result<()> {
    while is_going_back(engine.cx.db.read(), service_id).await? {
        sleep(ASK_EVERY).await;
    }
    Ok(())
}

/// Call this before anything of a new version runs. A push can come while the app is taken back.
/// Afterwards a new version could change the database again, although it would not go live.
pub async fn wait_for_database(
    engine: &Engine,
    row: &deploys::Model,
    stop: &CancellationToken,
) -> Result<Option<String>> {
    let db = engine.cx.db.read();
    let waited = is_going_back(db, &row.service_id).await?;
    tokio::select! {
        done = wait_while_going_back(engine, &row.service_id) => done?,
        () = stop.cancelled() => return Err(Error::conflict("The deploy was stopped.")),
    }
    let service = Found::find_active(db, &row.service_id).await?.service;
    if is_held_back(db, &service).await? {
        return Err(Error::conflict(
            "This app went back together with its database, and a new version could change the data \
             again. Resume automatic deploys, then deploy again.",
        ));
    }
    Ok(waited.then(|| "Waited until the app was taken back with its database".to_owned()))
}

/// How a way back failed. It is saved in the job before the app starts again: from then on visitors
/// change the data, so no later try may touch it.
#[derive(Clone, Serialize, Deserialize)]
struct Failure {
    reason: String,
    /// Whether the database holds what it held before. If not, the app stays off, because only a
    /// person can decide what to do.
    kept: bool,
}

/// One way back, as the job says it.
struct Way<'a> {
    engine: &'a Engine,
    job_id: &'a str,
    tries: i64,
    service_id: &'a str,
    deploy_id: &'a str,
    backup_id: &'a str,
    before_id: &'a str,
    /// Of an earlier try.
    failed: Option<Failure>,
    /// Everything is done and said, only the job itself is not over.
    ended: bool,
}

impl<'a> Way<'a> {
    fn read(engine: &'a Engine, job_id: &'a str, payload: &'a Value, tries: i64) -> Result<Self> {
        let get = |name: &str| {
            payload[name].as_str().ok_or_else(|| Error::not_found(name.replace("_id", "")))
        };
        Ok(Self {
            engine,
            job_id,
            tries,
            service_id: get("service_id")?,
            deploy_id: get("deploy_id")?,
            backup_id: get("backup_id")?,
            before_id: get("before_id")?,
            ended: payload["ended"] == true,
            failed: serde_json::from_value(payload["failed"].clone()).internal()?,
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
        let failure = match &self.failed {
            Some(failure) if self.ended => return Err(Error::conflict(&*failure.reason)),
            Some(failure) => failure.clone(),
            None => {
                let host = self.engine.host(&found.service.server_id).await?;
                let Err(mut failure) = self.try_go(&*host, stop).await else { return Ok(()) };
                if !failure.kept {
                    failure.reason = format!("{} {}", failure.reason, self.what_now().await?);
                }
                if !self.save(&failure).await? {
                    return Err(self.lost());
                }
                failure
            }
        };
        if failure.kept
            && let Err(error) = self.start_live(&found).await
        {
            // Repair tries it again every minute.
            tracing::error!("{} does not start again: {error}", self.service_id);
        }
        self.write_down(&failure).await;
        let cx = &self.engine.cx;
        let told = async {
            let tx = cx.db.begin_write().await?;
            let Some(job) = self.own_job().one(&*tx).await? else { return Ok(()) };
            mark_ended(&tx, job).await?;
            self.tell(&tx, &found, &failure).await?;
            tx.commit().await
        };
        if let Err(error) = told.await {
            // Repair does it, because the job has not `ended`.
            tracing::error!("the team was not told about {}: {error}", self.service_id);
        }
        Err(Error::conflict(failure.reason))
    }

    async fn try_go(
        &self,
        host: &dyn Host,
        stop: &CancellationToken,
    ) -> std::result::Result<(), Failure> {
        let again = self.tries > 1;
        // No version may write while the data changes. A newer one could even change the structure
        // again when it starts, so everybody else leaves this app alone until the job is over.
        if let Err(error) = self.stop_app(host).await {
            return Err(self.put_back(sentence(&error), stop).await);
        }
        let backups = Backups::new(self.engine);
        let restored = backups.try_restore(self.backup_id, Some(self.before_id), None, again, stop);
        restored.await.map_err(|failed| Failure {
            reason: failed.error.public_message(),
            kept: failed.kept,
        })?;
        if !self.is_ours(stop).await {
            return Err(Failure { reason: self.lost().public_message(), kept: false });
        }
        let started = deploy::rollback(self.engine, self.service_id, self.deploy_id).await;
        let Err(error) = started else { return Ok(()) };
        let reason = format!("The earlier version does not start: {}", sentence(&error));
        if let Err(error) = self.stop_app(host).await {
            // It could write while the data is put back.
            let reason = format!("{reason} It could not be stopped either: {}", sentence(&error));
            return Err(Failure { reason, kept: false });
        }
        Err(self.put_back(reason, stop).await)
    }

    async fn stop_app(&self, host: &dyn Host) -> Result<()> {
        // Whoever starts containers of the app now ends first, and whoever comes later sees that the
        // app goes back.
        let _held = compose::lock_soon(self.service_id).await?;
        let all = host.list().await?;
        commands::make_way(self.engine, host, self.service_id, &all).await?;
        for state in all {
            let own = state.labels.get(deploy::SERVICE).is_some_and(|id| id == self.service_id);
            if own && (state.running || state.restarting) {
                deploy::stop_container(self.engine, host, &state).await?;
            }
        }
        Ok(())
    }

    /// Gives the database the data from right before again, if it may have lost it.
    async fn put_back(&self, reason: String, stop: &CancellationToken) -> Failure {
        if !self.is_ours(stop).await {
            return Failure { reason, kept: false };
        }
        let back = async {
            let backups = Backups::new(self.engine);
            let row = backups.find(self.before_id).await?;
            if row.state != BackupState::Done {
                // The data only changes after this copy is complete.
                return Ok(());
            }
            let database = row.service_id.as_deref().unwrap_or_default();
            let _held = databases::hold(database).await;
            let database = backups.service(database).await?;
            if self.tries > 1 {
                backups.end_old_work(&database).await?;
            }
            backups.put_back(&database, self.before_id).await
        };
        match back.await {
            Ok(()) => Failure {
                reason: format!(
                    "{reason} So nothing was changed. The database has its data from right before."
                ),
                kept: true,
            },
            Err(error) => Failure {
                reason: format!(
                    "{reason} The data from right before could not be put back: {}",
                    sentence(&error)
                ),
                kept: false,
            },
        }
    }

    /// Another worker may do this job by now, such as after this machine slept. Then nothing may be
    /// changed here any more.
    async fn is_ours(&self, stop: &CancellationToken) -> bool {
        if stop.is_cancelled() {
            return false;
        }
        match self.own_job().one(self.engine.cx.db.read()).await {
            Ok(job) => job.is_some(),
            Err(error) => {
                tracing::warn!("{} cannot be read: {error}", self.job_id);
                false
            }
        }
    }

    fn own_job(&self) -> podnest_db::sea_orm::Select<jobs::Entity> {
        jobs::Entity::find_by_id(self.job_id)
            .filter(jobs::Column::State.eq(JobState::Running))
            .filter(jobs::Column::Worker.eq(&self.engine.worker))
            // The same worker can get it a second time.
            .filter(jobs::Column::Tries.eq(self.tries))
    }

    fn lost(&self) -> Error {
        Error::conflict("Another try goes on with this.")
    }

    /// Returns `false` and changes nothing if this is another worker's job by now.
    async fn save(&self, failure: &Failure) -> Result<bool> {
        let tx = self.engine.cx.db.begin_write().await?;
        let Some(job) = self.own_job().one(&*tx).await? else { return Ok(false) };
        let mut payload = job.payload.clone();
        payload.0["failed"] = json!(failure);
        let mut job = job.into_active_model();
        job.payload = Set(payload);
        job.update(&*tx).await?;
        if !failure.kept {
            set_stopped(&tx, self.service_id, true).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// For a person who finds the app off.
    async fn what_now(&self) -> Result<String> {
        let db = self.engine.cx.db.read();
        let copy = backups::Entity::find_by_id(self.before_id).one(db).await?;
        let database = copy.and_then(|copy| copy.service_id).unwrap_or_default();
        let database = services::Entity::find_by_id(database).one(db).await?;
        let database = database.map_or("the database".to_owned(), |service| service.name);
        Ok(format!(
            "The app is off, because {database} may not hold the newest data. Restore its backup \
             from {}, and then start the app.",
            moment(created_at_ms(self.before_id).unwrap_or_default())
        ))
    }

    async fn start_live(&self, found: &Found) -> Result<()> {
        let Some(live) = &found.service.live_deploy_id else { return Ok(()) };
        let db = self.engine.cx.db.read();
        if is_stopped(db, self.service_id).await? || is_asleep(db, self.service_id).await? {
            return Ok(());
        }
        let held = compose::lock(self.service_id).await;
        let host = self.engine.host(&found.service.server_id).await?;
        let row = deploy::find(self.engine, live).await?;
        // An earlier try may have started some.
        let wanted = deploy::copies::wanted(self.engine, &row).await?;
        let missing = deploy::copies::missing(&*host, &wanted).await?;
        if !missing.is_empty() {
            let row = deploy::renew_for(self.engine, found, &row, &missing).await?;
            deploy::start_these(self.engine, found, &row, &missing, &held).await?;
        }
        Ok(())
    }

    /// The page of the deploy sends people to its log for the reason.
    async fn write_down(&self, failure: &Failure) {
        let written = async {
            let row = deploy::find(self.engine, self.deploy_id).await?;
            let hidden = deploy::values(&open_env(&self.engine.cx, &row)?);
            let log = deploy::log::Writer::start(self.engine, self.deploy_id, &hidden).await?;
            let reason = log.hide(&failure.reason);
            log.say(&format!("Going back with the database failed: {reason}")).await;
            log.finish().await;
            Ok::<_, Error>(())
        };
        if let Err(error) = written.await {
            tracing::error!("the log does not say why {} failed: {error}", self.deploy_id);
        }
    }

    /// Without the reason, because that can repeat what the app or the database printed.
    async fn tell(&self, tx: &WriteTx, found: &Found, failure: &Failure) -> Result<()> {
        let cx = &self.engine.cx;
        let text = if failure.kept {
            "The version from before goes on with the data it had. The log of the earlier deploy \
             says why."
        } else {
            "The app is off, because its database may not hold the newest data. That data is still \
             saved as a backup. The log of the earlier deploy says which one to restore."
        };
        let notice = Notice {
            event: "deploy.rollback_failed".to_owned(),
            level: Level::Error,
            title: format!("{} could not go back with its database", found.service.name),
            text: text.to_owned(),
            facts: vec![Fact { name: "Project".into(), value: found.place.project.name.clone() }],
            url: None,
            at_ms: cx.clock.now_ms(),
        };
        let team_id = &found.place.project.team_id;
        notifications::send_about(tx, &*cx.clock, team_id, Some(&found.service.id), &notice).await
    }

    /// The job failed before it could say what happens to the app: after two crashes, or with an
    /// error that nobody expected. Now nobody works on it.
    async fn end(&self, error: &str) -> Result<()> {
        let db = self.engine.cx.db.read();
        let found = match Found::find_active(db, self.service_id).await {
            Err(Error::NotFound { .. }) => None,
            found => Some(found?),
        };
        let done = |found: &Found| found.service.live_deploy_id.as_deref() == Some(self.deploy_id);
        let found = found.filter(|found| !done(found));
        let failure = match (&found, &self.failed) {
            (None, _) => None,
            (_, Some(failure)) => Some(failure.clone()),
            (Some(_), None) => {
                // The data only changes after this copy is complete.
                let kept =
                    backup_state(self.engine, self.before_id).await? != Some(BackupState::Done);
                let end =
                    if kept { "Nothing was changed.".to_owned() } else { self.what_now().await? };
                let reason = format!("Podnest could not finish this. {error} {end}");
                Some(Failure { reason, kept })
            }
        };
        let tx = self.engine.cx.db.begin_write().await?;
        let job = jobs::Entity::find_by_id(self.job_id).one(&*tx).await?;
        let Some(job) = job.filter(|job| job.payload.0["ended"] != true) else { return Ok(()) };
        mark_ended(&tx, job).await?;
        if let (Some(found), Some(failure)) = (&found, &failure) {
            if !failure.kept {
                set_stopped(&tx, self.service_id, true).await?;
            }
            self.tell(&tx, found, failure).await?;
        }
        tx.commit().await?;
        if let Some(failure) = failure {
            self.write_down(&failure).await;
        }
        Ok(())
    }
}

async fn mark_ended(tx: &WriteTx, job: jobs::Model) -> Result<()> {
    let mut payload = job.payload.clone();
    payload.0["ended"] = json!(true);
    let mut job = job.into_active_model();
    job.payload = Set(payload);
    job.update(&**tx).await?;
    Ok(())
}

/// Decides about the apps whose way back just stopped somewhere. Until then nobody starts them.
pub async fn end_given_up(engine: &Engine) -> Result<()> {
    for job in ways_back(engine.cx.db.read()).await? {
        if job.state == JobState::Failed {
            let error = job.error.as_deref().unwrap_or_default();
            Way::read(engine, &job.id, &job.payload.0, job.tries)?.end(error).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_database_of_an_app_is_chosen() {
        let file = Some("/srv/db/app.db");
        let postgres = ("PG_URL", "postgres://shop:p@shop-db:5432/shop");
        assert_eq!(closeness(&[], "orders", None), None);
        assert_eq!(closeness(&[], "orders", file), Some(0));
        // Named in an env var counts more than only a folder, unless DATABASE_URL has the file.
        assert_eq!(closeness(&[postgres], "shop-db", None), Some(1));
        assert_eq!(closeness(&[postgres], "orders", file), Some(0));
        let both = [postgres, ("DATABASE_URL", "sqlite:///srv/db/app.db")];
        assert_eq!(closeness(&both, "orders", file), Some(2));
        assert_eq!(closeness(&both, "shop-db", None), Some(1));
        assert_eq!(closeness(&[("DATABASE_URL", postgres.1)], "shop-db", None), Some(2));
    }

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
