//! Proves that a backup is good, by restoring it.
//!
//! The copy goes into a new container with a new volume. Both are removed at the end, so the real
//! database is never touched. Podnest does this by itself for every backup, one at a time.
//!
//! There are three ends. The backup is good, the backup is broken, or the check itself could not be
//! done, for example because the server has no room for it. Only the second one is said about the
//! backup and sent to the team. The third one is the error of the job, and is tried again a day
//! later.

use std::{
    collections::{BTreeSet, HashSet},
    io::ErrorKind,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::TryStreamExt;
use podnest_actions::areas::{
    backups::{Subject, VERIFY, is_checked, is_tried, open_jobs, trial_of, verify_later},
    databases::{Settings, Upgrade},
    notifications,
};
use podnest_core::{ContainerCommand, Error, Result, created_at_ms};
use podnest_db::{
    entities::{backups, environments, jobs, servers, services},
    kinds::{BackupState, JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        QueryFilter, QueryOrder,
    },
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep, timeout},
};
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use super::{
    Backups, BoxRead, Source, backup_id,
    feed::{Fed, feed},
    inside::Trial,
    project,
    restore::NotLoaded,
    seal,
};
use crate::{
    databases::{Databases, download::Image},
    host::{CHECK, ENVIRONMENT, Host, RESERVED_BYTES, logs::newest_lines},
    work::{Every, Handler},
};

/// How the names of its container and volume start.
const NAME: &str = "check-";
const TRY_AGAIN_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a new, empty database may take until it answers.
const PATIENCE: Duration = Duration::from_secs(180);
pub(super) const LOOK_AT_DISK_EVERY: Duration = Duration::from_secs(5);
const ASK_EVERY: Duration = Duration::from_millis(500);
const NOT_STARTED: &str = "An empty database for the check did not start.";
const LET_GO: Duration = Duration::from_secs(10);
/// After this many crashes it will not start by itself.
const MOST_CRASHES: u32 = 3;
/// Databases compress their copies, so the data needs more room than the copy.
const GROWS: u64 = 4;
/// Left to the sites that run on the server.
const MEMORY_KEPT_MB: u64 = 256;
/// No database starts with less.
const LEAST_MEMORY_MB: u64 = 256;
/// An error can repeat a whole line of the data.
const LONGEST_REASON: usize = 500;

inventory::submit! {
    Handler {
        kind: JobKind::Verify,
        name: VERIFY,
        run: |engine, job, stop| Box::pin(async move {
            Backups::new(&engine).verify(backup_id(&job)?, &stop).await
        }),
    }
}

inventory::submit! {
    Every {
        name: "backups.verify",
        seconds: 60,
        run: |engine| Box::pin(async move { Backups::new(&engine).start_checks().await }),
    }
}

/// What a check found out about a backup.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Good,
    /// With the reason, for people.
    Broken(String),
}

impl Backups<'_> {
    /// Has the newest backup checked that never was, on each server that is not checking one now.
    /// It also removes what a check left behind that was cut off for good.
    pub async fn start_checks(&self) -> Result<()> {
        let cx = &self.engine.cx;
        for server in servers::Entity::find().all(cx.db.read()).await? {
            if let Err(error) = self.clear(&server.id).await {
                tracing::warn!("no old checks are removed on {}: {error}", server.id);
            }
        }

        // Looking first keeps an idle server from taking the write lock.
        let wanted = || {
            backups::Entity::find()
                .filter(backups::Column::State.eq(BackupState::Done))
                .filter(backups::Column::VerifiedAt.is_null())
                .filter(backups::Column::ServiceId.is_not_null())
                .order_by_desc(backups::Column::Id)
        };
        if wanted().one(cx.db.read()).await?.is_none() {
            return Ok(());
        }
        let tx = cx.db.begin_write().await?;
        let open = [JobState::Waiting, JobState::Running];
        let lately = cx.clock.now_ms() - TRY_AGAIN_AFTER_MS;
        let tried = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Verify))
            .filter(
                Condition::any()
                    .add(jobs::Column::State.is_in(open))
                    .add(jobs::Column::RunAt.gt(lately)),
            )
            .all(&*tx)
            .await?;
        let mut busy: HashSet<String> = tried
            .iter()
            .filter(|job| open.contains(&job.state))
            .map(|job| job.server_id.clone())
            .collect();
        for row in wanted().all(&*tx).await? {
            if tried.iter().any(|job| job.payload.0["backup_id"] == *row.id) {
                continue;
            }
            let service_id = row.service_id.as_deref().unwrap_or_default();
            // One in the bin is not checked.
            let Ok(subject) = Subject::find(&*tx, service_id).await else { continue };
            if busy.insert(subject.service.server_id.clone()) {
                verify_later(cx, &tx, &row.id, &subject).await?;
            }
        }
        tx.commit().await
    }

    /// Removes the containers and volumes of checks that no job works on. A volume can be left
    /// alone, if engine ended right after its container was removed.
    async fn clear(&self, server_id: &str) -> Result<()> {
        let (db, host) = (self.engine.cx.db.read(), self.engine.host(server_id).await?);
        let volumes = host.check_volumes().await?;
        let volumes = volumes.iter().filter_map(|(name, labels)| {
            let id = labels.get(CHECK)?;
            (name.strip_prefix(NAME) == Some(id)).then_some((&**id, labels.get(ENVIRONMENT)?))
        });
        let containers = host.list().await?;
        let containers = containers.iter().filter_map(|state| {
            Some((&**state.labels.get(CHECK)?, state.labels.get(ENVIRONMENT)?))
        });
        for (id, environment) in containers.chain(volumes).collect::<BTreeSet<_>>() {
            // Another install may use the same Docker.
            if environments::Entity::find_by_id(environment).one(db).await?.is_none() {
                continue;
            }
            // Asked after the list, so that a check that starts now is not taken for an old one.
            let jobs = open_jobs(db).await?;
            if !is_checked(&jobs, id) && !is_tried(&jobs, id) {
                remove(&*host, id).await?;
            }
        }
        Ok(())
    }

    /// Checks a backup, saves the result, and tells the team if it is broken. An error means that
    /// nothing was found out about the backup.
    pub async fn verify(&self, backup_id: &str, stop: &CancellationToken) -> Result<()> {
        let row = self.find(backup_id).await?;
        let service_id = row.service_id.as_deref().ok_or_else(|| Error::not_found("database"))?;
        if row.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be checked."));
        }
        let service =
            services::Entity::find_by_id(service_id).one(self.engine.cx.db.read()).await?;
        let service = service.ok_or_else(|| Error::not_found("database"))?;
        let host = self.engine.host(&service.server_id).await?;
        // What an interrupted try may have left behind.
        remove(&*host, backup_id).await?;
        let verdict = self.examine(&row, backup_id, &service, &host, stop).await;
        if let Err(error) = remove(&*host, backup_id).await {
            // `clear` does it later.
            tracing::warn!("the check of {backup_id} could not be removed: {error}");
        }
        self.save(backup_id, verdict?).await
    }

    /// Tries a backup of something else before it goes into this service. An error says why it cannot.
    pub(super) async fn try_for(
        &self,
        row: &backups::Model,
        service: &services::Model,
        stop: &CancellationToken,
    ) -> Result<()> {
        if let Some(part) = &row.part {
            self.fits_part(&row.id, &self.in_project(service, part).await?).await?;
        }
        let host = self.engine.host(&service.server_id).await?;
        let trial = trial_of(&row.id);
        remove(&*host, &trial).await?;
        let verdict = self.examine(row, &trial, service, &host, stop).await;
        if let Err(error) = remove(&*host, &trial).await {
            // `clear` does it later.
            tracing::warn!("the trial of {} could not be removed: {error}", row.id);
        }
        match verdict? {
            Verdict::Good => Ok(()),
            Verdict::Broken(reason) => Err(Error::conflict(format!(
                "This backup does not fit. It needs the same kind of database, a version that is not \
                 older, and sometimes the same database name. {reason}"
            ))),
        }
    }

    /// Loads a backup of a database into a container without a network, lets `work` change and read
    /// the copy there, and removes it however that ends. The copy has the login of the real database.
    ///
    /// `trial` names the container and must be one of a kind. The payload of the job that calls this
    /// must hold it as `trial`, or the copy is taken for one that was left behind.
    ///
    /// It ends when the disk gets full, but not after a time: that is for the caller to decide, with
    /// `stop`. What a database says in an error can repeat some of its data.
    pub async fn on_a_copy<T, F: Future<Output = Result<T>>>(
        &self,
        backup_id: &str,
        trial: &str,
        stop: &CancellationToken,
        work: impl FnOnce(Source) -> F,
    ) -> Result<T> {
        let row = self.find(backup_id).await?;
        if row.state != BackupState::Done || row.verify_result.is_some() {
            return Err(Error::conflict("This backup is not complete, or it failed its check."));
        }
        let service_id = row.service_id.as_deref().ok_or_else(|| Error::not_found("database"))?;
        let service = self.service(service_id).await?;
        if project::has_files(&service) {
            return Err(Error::conflict("This backup is not one of a database."));
        }
        let host = self.engine.host(&service.server_id).await?;
        remove(&*host, trial).await?;
        let result = async {
            match self.examine(&row, trial, &service, &host, stop).await? {
                Verdict::Broken(reason) => Err(Error::conflict(reason)),
                Verdict::Good => {
                    let copy = self.copy_of(&service, &host, trial).await?;
                    // Changing every row can double the size of a table.
                    let watched = async {
                        tokio::select! {
                            result = work(copy) => result,
                            error = no_room(&*host, LOOK_AT_DISK_EVERY) => Err(error),
                        }
                    };
                    until(stop, watched).await
                }
            }
        }
        .await;
        if let Err(error) = remove(&*host, trial).await {
            // `clear` does it later.
            tracing::warn!("the copy {trial} could not be removed: {error}");
        }
        result
    }

    /// The database as it is in the container of a check.
    pub(super) async fn copy_of(
        &self,
        service: &services::Model,
        host: &Arc<dyn Host>,
        id: &str,
    ) -> Result<Source> {
        let databases =
            Databases::new(self.engine.cx.db.clone(), self.engine.cx.secrets.clone(), host.clone());
        let mut database = databases.open(&service.id).await?;
        database.spec.name = name(id);
        database.spec.volume = name(id);
        database.spec.tls = None;
        Ok(Source { host: host.clone(), database })
    }

    async fn save(&self, backup_id: &str, verdict: Verdict) -> Result<()> {
        let cx = &self.engine.cx;
        let tx = cx.db.begin_write().await?;
        // Deleted in the meantime.
        let Some(row) = backups::Entity::find_by_id(backup_id).one(&*tx).await? else {
            return Ok(());
        };
        let now = cx.clock.now_ms();
        let (service_id, part) = (row.service_id.clone(), row.part.clone());
        let mut row = row.into_active_model();
        row.verified_at = Set(Some(now));
        row.verify_result = Set(match &verdict {
            Verdict::Good => None,
            Verdict::Broken(reason) => Some(reason.clone()),
        });
        row.update(&*tx).await?;
        if let (Verdict::Broken(_), Some(service_id)) = (&verdict, service_id)
            && let Ok(subject) = Subject::find(&*tx, &service_id).await
            && let Ok(subject) = subject.only(part)
        {
            let notice = notice(backup_id, &subject, now);
            let team_id = &subject.place.project.team_id;
            notifications::send_about(&tx, &*cx.clock, team_id, Some(&service_id), &notice).await?;
        }
        tx.commit().await
    }

    async fn examine(
        &self,
        row: &backups::Model,
        id: &str,
        service: &services::Model,
        host: &Arc<dyn Host>,
        stop: &CancellationToken,
    ) -> Result<Verdict> {
        self.examine_with(None, row, id, service, host, stop).await
    }

    /// Tries a backup with the version that its database gets next.
    pub(super) async fn try_version(
        &self,
        next: &Upgrade,
        service: &services::Model,
        stop: &CancellationToken,
    ) -> Result<()> {
        let host = self.engine.host(&service.server_id).await?;
        let row = self.find(&next.before_id).await?;
        let trial = trial_of(&row.id);
        remove(&*host, &trial).await?;
        let verdict = self.examine_with(Some(next), &row, &trial, service, &host, stop).await;
        if let Err(error) = remove(&*host, &trial).await {
            // `clear` does it later.
            tracing::warn!("the trial of {} could not be removed: {error}", row.id);
        }
        match verdict? {
            Verdict::Good => Ok(()),
            Verdict::Broken(reason) => Err(Error::conflict(format!(
                "The data does not fit into version {}. {reason}",
                next.version
            ))),
        }
    }

    /// `id` names the container and the volume of this check. `next` is the version to try it with, in
    /// place of the one that the database has.
    async fn examine_with(
        &self,
        next: Option<&Upgrade>,
        row: &backups::Model,
        id: &str,
        service: &services::Model,
        host: &Arc<dyn Host>,
        stop: &CancellationToken,
    ) -> Result<Verdict> {
        let work = self.look_into(next, row, id, service, host, stop);
        // Whoever called this removes the container.
        timeout(self.limits.longest, work).await.unwrap_or_else(|_| Err(self.limits.too_long()))
    }

    async fn look_into(
        &self,
        next: Option<&Upgrade>,
        row: &backups::Model,
        id: &str,
        service: &services::Model,
        host: &Arc<dyn Host>,
        stop: &CancellationToken,
    ) -> Result<Verdict> {
        // All of it, before anything is started for it.
        let data = match self.whole(row).await? {
            Ok(data) => data,
            Err(reason) => return Ok(Verdict::Broken(reason)),
        };
        let read = async { Ok(copy(&mut { data }, &mut sink()).await) };
        let size = match until(stop, read).await? {
            Ok(size) => size,
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                return Ok(Verdict::Broken(error.to_string()));
            }
            Err(error) => {
                return Err(Error::conflict(format!(
                    "The backup could not be read to its end: {error}"
                )));
            }
        };
        if project::is_of_files(row, service) {
            return self.examine_files(row, id, service, host, stop).await;
        }
        check_disk(&**host, size).await?;
        if let Some(part) = &row.part {
            return self.examine_part(row, part, id, service, &**host, stop).await;
        }

        let mut source = self.copy_of(service, host, id).await?;
        let mut image = Settings::read(service)?.limits.image;
        if let Some(next) = next {
            source.database.spec.version.clone_from(&next.version);
            image.clone_from(&next.image);
        }
        let wanted = source.database.spec.memory_mb;
        source.database.spec.memory_mb = memory(&**host, wanted).await?;
        // Only the second refusal counts. The first can come from trouble with the server, such as
        // a restart of Docker.
        let image = OwnImage { service_id: &service.id, name: image };
        if self.refusal(&source, &image, row, id, wanted, stop).await?.is_none() {
            return Ok(Verdict::Good);
        }
        remove(&**host, id).await?;
        let refusal = self.refusal(&source, &image, row, id, wanted, stop).await?;
        Ok(refusal.map_or(Verdict::Good, Verdict::Broken))
    }

    /// Like `examine`, for one database of a project.
    async fn examine_part(
        &self,
        row: &backups::Model,
        part: &str,
        id: &str,
        service: &services::Model,
        host: &dyn Host,
        stop: &CancellationToken,
    ) -> Result<Verdict> {
        let mut trial = Trial::find(self.engine, service, part).await?;
        let wanted = trial.spec.memory_mb;
        prepare_part(host, &mut trial, id).await?;
        let mut last = None;
        // As above, only the second refusal counts.
        for _ in 0..2 {
            remove(host, id).await?;
            let ready = trial.kind.ready();
            start_part(host, &trial, stop).await?;
            let cut_off = Arc::new(AtomicBool::new(false));
            let data = note_errors(self.read(&row.id).await?, cut_off.clone());
            let load = async {
                tokio::select! {
                    loaded = trial.load(host, data, self.limits) => Ok(loaded),
                    error = no_room(host, LOOK_AT_DISK_EVERY) => Err(error),
                }
            };
            let Err(failed) = until(stop, load).await? else { return Ok(Verdict::Good) };
            let short = trial.spec.memory_mb < wanted;
            let cut_off = cut_off.load(Ordering::Relaxed);
            last = Some(blame(host, &trial.spec.name, &ready, failed, cut_off, short).await?);
        }
        Ok(last.map_or(Verdict::Good, Verdict::Broken))
    }

    /// Unpacks the files of a project without saving them, because that takes no room.
    async fn examine_files(
        &self,
        row: &backups::Model,
        id: &str,
        service: &services::Model,
        host: &Arc<dyn Host>,
        stop: &CancellationToken,
    ) -> Result<Verdict> {
        let cut_off = Arc::new(AtomicBool::new(false));
        let data = note_errors(self.read(&row.id).await?, cut_off.clone());
        let files = match project::files_in(data).await {
            Err(Error::Conflict { message }) if !cut_off.load(Ordering::Relaxed) => {
                return Ok(Verdict::Broken(message));
            }
            files => files?,
        };
        let mut spec = project::helper(name(id), service);
        spec.labels.insert(CHECK.to_owned(), id.to_owned());
        until(stop, host.pull_image(&spec.image)).await?;
        host.start(&spec).await?;
        let unpack = ["sh", "-c", "tar x -O > /dev/null"].map(String::from);
        let unpack = ContainerCommand::new(unpack);
        let work = feed(&**host, &spec.name, &unpack, files, self.limits);
        let error = match until(stop, work).await? {
            Fed::Done => return Ok(Verdict::Good),
            Fed::Failed(error) => error,
            Fed::Overdue(error) => return Err(error),
        };
        // Whatever is the server's fault says nothing about the backup.
        let state = host.state(&spec.name).await?;
        if cut_off.load(Ordering::Relaxed) || !state.is_some_and(|state| state.running) {
            return Err(Error::conflict(format!("The check was cut off: {error}")));
        }
        Ok(Verdict::Broken(shorten(&format!("Its files could not be unpacked: {error}"))))
    }

    /// Restores the backup once into a new, empty database, and returns why that database refused
    /// the data. An error says nothing about the backup: it comes from the server, from the place
    /// that keeps the backup, or from the missing network.
    async fn refusal(
        &self,
        source: &Source,
        image: &OwnImage<'_>,
        row: &backups::Model,
        id: &str,
        wanted_mb: u64,
        stop: &CancellationToken,
    ) -> Result<Option<String>> {
        let (host, spec) = (&*source.host, &source.database.spec);
        source.start_empty(image.service_id, id, image.name.clone(), stop).await?;
        let cut_off = Arc::new(AtomicBool::new(false));
        let data = note_errors(self.read(&row.id).await?, cut_off.clone());
        let load = async {
            tokio::select! {
                loaded = source.load_within(data, self.limits) => Ok(loaded),
                error = no_room(host, LOOK_AT_DISK_EVERY) => Err(error),
            }
        };
        let Err(failed) = until(stop, load).await? else { return Ok(None) };
        let short = spec.memory_mb < wanted_mb;
        let cut_off = cut_off.load(Ordering::Relaxed);
        let ready = source.database.engine.ready(spec);
        blame(host, &spec.name, &ready, failed, cut_off, short).await.map(Some)
    }

    /// The data of a backup, or why the backup is broken. An error means that its store does not
    /// answer now, which says nothing about the backup.
    async fn whole(&self, row: &backups::Model) -> Result<Result<BoxRead, String>> {
        let gone = "Its file is no longer in the place that keeps the backups.";
        let Some(name) = &row.location else { return Ok(Err(gone.to_owned())) };
        let store = self.store(&row.store_id).await?;
        let file = match store.get(name).await {
            Ok(file) => file,
            Err(Error::NotFound { .. }) => {
                // A disk that is not mounted looks the same as a deleted file.
                store.list().await?;
                return Ok(Err(gone.to_owned()));
            }
            Err(error) => return Err(error),
        };
        match seal::open(&self.engine.cx.secrets, &row.id, file).await {
            Err(Error::Conflict { message }) => Ok(Err(message)),
            opened => opened.map(Ok),
        }
    }
}

/// The image that a person chose for a database, if there is one.
struct OwnImage<'a> {
    service_id: &'a str,
    name: Option<String>,
}

impl Source {
    /// Starts this database for the first time, and waits until it answers.
    pub(super) async fn start_empty(
        &self,
        service_id: &str,
        id: &str,
        image: Option<String>,
        stop: &CancellationToken,
    ) -> Result<()> {
        let (host, db) = (&self.host, &self.database);
        let mut spec = db.engine.container(&db.spec)?;
        let image = Image::set(&mut spec, service_id, image);
        // The data can hold programs, such as triggers and views that ask other databases. They must
        // not reach the real one, the apps or the internet.
        spec.offline = true;
        spec.aliases.clear();
        spec.ports.clear();
        spec.labels.insert(CHECK.to_owned(), id.to_owned());
        until(stop, image.get(&**host)).await?;
        // Not stopped halfway, because Docker would go on, and nobody would remove the container.
        image.start(&**host, &spec).await?;
        let answer = answers_soon(&**host, &spec.name, &db.engine.ready(&db.spec), stop).await;
        match answer {
            Err(Error::Conflict { message }) if message == NOT_STARTED => {
                let mut reason = message;
                let last = newest_lines(&**host, &spec.name, 5).await;
                if !last.is_empty() {
                    let last: Vec<_> = last.into_iter().map(|line| line.text).collect();
                    let last = self.clean(&last.join(
                        "
",
                    ));
                    reason.push_str(&format!(
                        " Its last log lines:
{last}
"
                    ));
                }
                Err(Error::conflict(reason))
            }
            answer => answer,
        }
    }
}

/// The container of a check for a database inside a project gets its name and its memory.
pub(super) async fn prepare_part(host: &dyn Host, trial: &mut Trial, id: &str) -> Result<()> {
    if host.image_id(&trial.spec.image).await?.is_none() {
        return Err(Error::conflict(
            "The image of this database is not on the server any more. Deploy the project again.",
        ));
    }
    trial.spec.name = name(id);
    trial.spec.labels.insert(CHECK.to_owned(), id.to_owned());
    trial.spec.memory_mb = memory(host, trial.spec.memory_mb).await?;
    Ok(())
}

pub(super) async fn start_part(
    host: &dyn Host,
    trial: &Trial,
    stop: &CancellationToken,
) -> Result<()> {
    // Not stopped halfway, because Docker would go on, and nobody would remove it.
    host.start(&trial.spec).await?;
    answers_soon(host, &trial.spec.name, &trial.kind.ready(), stop).await
}

/// Waits until a new, empty database answers.
async fn answers_soon(
    host: &dyn Host,
    container: &str,
    ready: &ContainerCommand,
    stop: &CancellationToken,
) -> Result<()> {
    let start = Instant::now();
    loop {
        let state = host.state(container).await?;
        let gone = || Error::conflict("The container of the check was removed.");
        let state = state.ok_or_else(gone)?;
        // It may stop between the two questions, so an error here only means "not yet".
        if state.running
            && host.exec_with(&state.id, ready).await.is_ok_and(|out| out.exit_code == 0)
        {
            return Ok(());
        }
        if state.out_of_memory || state.restarts >= MOST_CRASHES || start.elapsed() >= PATIENCE {
            return Err(Error::conflict(NOT_STARTED));
        }
        let pause = async {
            sleep(ASK_EVERY).await;
            Ok(())
        };
        until(stop, pause).await?;
    }
}

/// Why a database refused the data of a backup. An error says nothing about the backup: it comes from
/// the server, from the place that keeps the backup, or from the missing network. `short` means that
/// it had less memory than the real one.
async fn blame(
    host: &dyn Host,
    container: &str,
    ready: &ContainerCommand,
    NotLoaded { error, overdue }: NotLoaded,
    cut_off: bool,
    short: bool,
) -> Result<String> {
    if cut_off {
        return Err(Error::conflict(
            "The place that keeps the backup stopped answering during the check.",
        ));
    }
    if overdue {
        return Err(error);
    }
    // Whatever is the server's fault says nothing about the backup.
    let state = host
        .state(container)
        .await?
        .ok_or_else(|| Error::conflict("The container of the check was removed."))?;
    if state.out_of_memory || short {
        return Err(Error::conflict("The server has too little free memory to check this backup."));
    }
    check_disk(host, 0).await?;
    // One that crashes again and again is not slow: it cannot live with the data.
    if state.running
        && state.restarts < MOST_CRASHES
        && !host.exec_with(container, ready).await.is_ok_and(|out| out.exit_code == 0)
    {
        return Err(Error::conflict(
            "The copy did not answer in time. The server may be too busy to check this backup.",
        ));
    }
    if matches!(error, Error::Internal(_)) {
        return Err(error);
    }
    let reason = error.public_message();
    if wants_network(&reason) {
        return Err(Error::conflict(format!(
            "This backup can only be restored with a network, because its data asks another \
                 server. Checks have none, so that they never change anything outside: {}",
            shorten(&reason)
        )));
    }
    Ok(shorten(&format!("A copy of it could not be restored: {reason}")))
}

pub(super) async fn until<T>(
    stop: &CancellationToken,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        result = work => result,
        () = stop.cancelled() => Err(Error::conflict("The check was stopped.")),
    }
}

/// The name of the container of a check, and of its volume.
pub(super) fn name(backup_id: &str) -> String {
    format!("{NAME}{backup_id}")
}

pub(super) async fn remove(host: &dyn Host, backup_id: &str) -> Result<()> {
    host.remove(&name(backup_id)).await?;
    // If the check was cut off while the container started, Docker can need a moment to let go.
    let start = Instant::now();
    loop {
        match host.remove_volume(&name(backup_id)).await {
            Err(Error::Conflict { .. }) if start.elapsed() < LET_GO => sleep(ASK_EVERY).await,
            result => return result,
        }
    }
}

/// Lets the data pass, and notes whether reading it failed.
pub(crate) fn note_errors(data: BoxRead, failed: Arc<AtomicBool>) -> BoxRead {
    let data = ReaderStream::with_capacity(data, 64 * 1024)
        .inspect_err(move |_| failed.store(true, Ordering::Relaxed));
    Box::pin(StreamReader::new(data))
}

/// The live databases and sites must not run out of space because of a check.
pub(super) async fn check_disk(host: &dyn Host, size: u64) -> Result<()> {
    let needed = RESERVED_BYTES + size.saturating_mul(GROWS);
    if host.disk().await?.free_bytes >= needed {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "The server has too little free disk space to check this backup. It needs about {:.1} GB.",
        needed as f64 / (1024.0 * 1024.0 * 1024.0)
    )))
}

/// Ends when the data takes more room than expected, before the live databases have none left.
pub(super) async fn no_room(host: &dyn Host, every: Duration) -> Error {
    loop {
        sleep(every).await;
        // Docker may be busy for a moment.
        if host.disk().await.is_ok_and(|disk| disk.is_full()) {
            return Error::conflict(
                "The server has too little free disk space to check this backup.",
            );
        }
    }
}

/// Whether a database refused its data only because it could not reach another server.
fn wants_network(reason: &str) -> bool {
    let reason = reason.to_lowercase();
    [
        "translate host name",
        "resolve host",
        "name resolution",
        "could not establish connection",
        "network is unreachable",
        "dns_error",
        "not found address of host",
        "can't connect to",
        "unable to connect to foreign",
    ]
    .iter()
    .any(|sign| reason.contains(sign))
}

/// How much memory the check may use, at most as much as the database itself.
pub(super) async fn memory(host: &dyn Host, wanted_mb: u64) -> Result<u64> {
    let usage = host.server_usage().await?;
    let free = usage.memory_total_bytes.saturating_sub(usage.memory_used_bytes) / (1024 * 1024);
    let most = wanted_mb.min(free.saturating_sub(MEMORY_KEPT_MB));
    if most < LEAST_MEMORY_MB.min(wanted_mb) {
        return Err(Error::conflict("The server has too little free memory to check this backup."));
    }
    Ok(most)
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(LONGEST_REASON) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Without the reason, because that can repeat some of the data, and this goes to chats and
/// inboxes. The dashboard shows it.
fn notice(backup_id: &str, subject: &Subject, now: i64) -> Notice {
    let fact = |name: &str, value: String| Fact { name: name.to_owned(), value };
    let made = created_at_ms(backup_id).unwrap_or_default();
    let made = time::OffsetDateTime::from_unix_timestamp(made / 1000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let made = format!("{} {:02}:{:02} UTC", made.date(), made.hour(), made.minute());
    let name = subject.name();
    Notice {
        event: "backup.check_failed".to_owned(),
        level: Level::Error,
        title: format!("A backup of {name} is broken"),
        text: "Podnest tried to restore it in a separate container, and that did not work. Do not \
               rely on this backup. The real database was not touched. Make a new backup, and look \
               at the reason in the dashboard."
            .to_owned(),
        facts: vec![
            fact("Project", subject.place.project.name.clone()),
            fact("Backup from", made),
            fact("Backup", backup_id.to_owned()),
        ],
        url: None,
        at_ms: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_network_is_not_the_fault_of_the_backup() {
        for reason in [
            "ERROR:  could not establish connection\nDETAIL:  could not translate host name \"db\"",
            "Code: 198. DB::Exception: Not found address of host: db. (DNS_ERROR)",
            "ERROR 1429 (HY000): Unable to connect to foreign data source",
        ] {
            assert!(wants_network(reason), "{reason}");
        }
        assert!(!wants_network("ERROR:  relation \"items\" already exists"));
    }
}
