use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use podnest_actions::areas::backups::{
    NewBackup, PODNEST, RESTORE, enqueue_later, hold_data, is_own,
};
use podnest_core::{Error, Result, created_at_ms};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backups, jobs, services},
    kinds::{BackupReason, BackupState, JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use podnest_integrations::databases::UNCHANGED;
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{
    Backups, BoxRead, LIMITS, Source,
    feed::{Limits, Overdue, counted},
    make::check_room,
    project::{files_in, has_files, is_of_files, what},
};
use crate::databases;

/// How long a backup of Podnest itself stays that was only made because of a restore.
const KEEP_NOTE_MS: i64 = 7 * 24 * 3_600_000;
/// So that one is enough for many restores.
const NOTE_AFTER_MS: i64 = 5 * 60_000;
/// And they never fill a place, however often somebody restores something.
const NOTE_EVERY_MS: i64 = 60 * 60_000;
const PATIENCE: Duration = Duration::from_secs(180);
const ASK_EVERY: Duration = Duration::from_millis(500);
const STILL_SAVED: &str = "The data from right before is still saved as a backup, so restore that \
                           one.";

const STAYS_OFF: &str = "It stays stopped, because its files may not be complete. Start it when they \
                         are right again.";

/// How the error of a job begins that the queue gave up.
const INTERRUPTED: &str = "It was interrupted";

/// Restores that the queue gave up after two crashes, until `explain_given_up` has seen them.
fn given_up() -> Condition {
    Condition::all()
        .add(jobs::Column::State.eq(JobState::Failed))
        .add(jobs::Column::Error.starts_with(INTERRUPTED))
        .add(jobs::Column::Error.ends_with("so it was stopped."))
}

/// Whether a restore of this service has begun and not ended, also if engine was interrupted in it.
pub(crate) async fn is_restoring(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let open = Condition::all()
        .add(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .add(jobs::Column::Tries.gt(0));
    let begun = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Restore))
        .filter(jobs::Column::GroupKey.eq(service_id))
        .filter(Condition::any().add(open).add(given_up()));
    let ended = |job: &jobs::Model| job.state == JobState::Failed;
    // Going back with the database ends in its own way.
    let begun = begun.all(db).await?;
    Ok(begun.iter().any(|job| !ended(job) || job.payload.0["handler"] == RESTORE))
}

/// A restore that did not work.
pub struct Failed {
    pub error: Error,
    /// Whether the database holds what it held before the restore.
    pub kept: bool,
}

pub(super) const LOCKED: &str =
    "An app may keep a table locked. Stop the apps that use this database, and try again.";

/// Data that did not get into a database.
pub(super) struct NotLoaded {
    pub error: Error,
    /// It waited too long, which says nothing about the data. The database must restart before the
    /// next try, because a command or the lock of an app may still be there.
    pub overdue: bool,
}

impl From<Error> for NotLoaded {
    fn from(error: Error) -> Self {
        // MySQL and MariaDB, then PostgreSQL. Not only the words, because an error can quote a row.
        let locked = error.public_message().lines().any(|line| {
            line.contains("ERROR 1205 (HY000)")
                || line.trim_end().ends_with("ERROR:  canceling statement due to lock timeout")
        });
        if !locked {
            return Self { error, overdue: false };
        }
        let error = Error::conflict(format!("{} {LOCKED}", sentence(&error)));
        Self { error, overdue: true }
    }
}

impl Backups<'_> {
    /// Replaces the data of a database, app or project with that of a backup.
    ///
    /// Nothing is touched before the data of now is saved as `before_id`, and the whole backup was
    /// read once and found intact. If the restore then fails anyway, the data of now is put back.
    ///
    /// After a crash it runs `again`. The copy from before is then already there, and is not made a
    /// second time, because the database may be half restored by now. For the same reason, the copy
    /// is put back whatever goes wrong in the second try.
    ///
    /// `into` is another service than the one it was made from. The backup is then tried in a
    /// container of its own first, because nobody knows whether it fits.
    pub async fn restore(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        into: Option<&str>,
        again: bool,
        stop: &CancellationToken,
    ) -> Result<()> {
        let restored = self.try_restore(backup_id, before_id, into, again, stop).await;
        restored.map_err(|failed| failed.error)
    }

    /// Like `restore`. If it fails, it says what became of the data.
    pub async fn try_restore(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        into: Option<&str>,
        again: bool,
        stop: &CancellationToken,
    ) -> std::result::Result<(), Failed> {
        // Before this try has done anything.
        let early = |error| Failed { error, kept: !again };
        let row = self.find(backup_id).await.map_err(early)?;
        let missing = || early(Error::not_found("service"));
        let service_id = into.or(row.service_id.as_deref()).ok_or_else(missing)?;
        let service = self.service(service_id).await.map_err(early)?;
        let restored = self.replace(&row, &service, before_id, into.is_some(), again, stop).await;
        if !is_of_files(&row, &service) {
            return restored;
        }
        let kept = restored.as_ref().err().is_none_or(|failed| failed.kept);
        // Another worker has the job now, and goes on with it.
        if !kept && stop.is_cancelled() {
            return restored;
        }
        let end = if kept { self.wake(service_id).await } else { self.stay_off(service_id).await };
        if let Err(error) = end {
            return Err(Failed { error, kept: kept && restored.is_err() });
        }
        restored.map_err(|failed| match kept {
            true => failed,
            false => {
                let error = format!("{} {STAYS_OFF}", sentence(&failed.error));
                Failed { error: Error::conflict(error), kept }
            }
        })
    }

    async fn replace(
        &self,
        row: &backups::Model,
        service: &services::Model,
        before_id: Option<&str>,
        other: bool,
        again: bool,
        stop: &CancellationToken,
    ) -> std::result::Result<(), Failed> {
        let early = |error| Failed { error, kept: !again };
        let what = what(row, service);
        let half = match before_id {
            Some(id) => self.find(id).await.map_err(early)?.state == BackupState::Done,
            None => again,
        };
        if !half {
            // Before the data of now is saved, because it would change meanwhile.
            self.end_given_up(service).await.map_err(|error| Failed { error, kept: true })?;
        }
        // The copy from before is made after it, so with that it has passed.
        let fits = if other && !(half && before_id.is_some()) {
            self.try_for(row, service, stop).await
        } else {
            Ok(())
        };
        let prepared = match fits {
            Err(error) => Err(error),
            Ok(()) => tokio::select! {
                prepared = self.prepare(row, service, before_id, stop) => prepared,
                () = stop.cancelled() => {
                    let error = Error::conflict("The restore was stopped.");
                    return Err(Failed { error, kept: !half });
                }
            },
        };
        // From here on it is not stopped halfway, because that is worse than any end. A repair must
        // not touch the container either, which may stop on purpose.
        let _held = databases::hold(&service.id).await;
        if half && let Err(error) = self.end_old_work(service).await {
            let end = if before_id.is_some() { STILL_SAVED } else { "" };
            let error = format!("{} {end}", sentence(&error));
            return Err(Failed { error: Error::conflict(error.trim_end()), kept: false });
        }
        let error = match prepared {
            Ok(()) => match self.load(service, row).await {
                Ok(()) => return Ok(()),
                // Refused before anything was removed, so there is nothing to put back. After a crash
                // the database may be half restored already.
                Err(error) if !half && is_unchanged(&error) => {
                    let error = format!("The backup could not be restored: {}", sentence(&error));
                    return Err(Failed { error: Error::conflict(error), kept: true });
                }
                Err(error) => error,
            },
            Err(error) if half => error,
            Err(error) => {
                let reason = sentence(&error);
                let error = Error::conflict(format!("{reason} So nothing was changed."));
                return Err(Failed { error, kept: true });
            }
        };
        let mut kept = false;
        let end = match before_id {
            None => format!(
                "The data from before was not saved, and the {what} may now hold only a part of \
                 the data."
            ),
            Some(before_id) => match self.put_back(service, before_id).await {
                Ok(()) => {
                    kept = true;
                    format!("The {what} has its data from right before again.")
                }
                Err(error) => format!(
                    "Putting the data from right before back failed too: {} {STILL_SAVED}",
                    sentence(&error)
                ),
            },
        };
        let error = format!("The backup could not be restored: {} {end}", sentence(&error));
        Err(Failed { error: Error::conflict(error), kept })
    }

    pub(super) async fn put_back(&self, service: &services::Model, backup_id: &str) -> Result<()> {
        self.load(service, &self.find(backup_id).await?).await
    }

    /// Gives a service the data of a backup, and remembers that. The caller has `databases::hold`.
    pub(super) async fn load(&self, service: &services::Model, row: &backups::Model) -> Result<()> {
        let backup_id = &*row.id;
        if let Some(part) = &row.part {
            // The note is about all the data of a service.
            return self.load_part(service, part, self.read(backup_id).await?).await;
        }
        self.fill(service, backup_id).await?;
        // The data is there, whatever happens to the note.
        if let Err(error) = self.note(&service.id, backup_id).await {
            tracing::error!(
                "nobody knows after a lost server that {} was restored: {error}",
                service.id
            );
        }
        Ok(())
    }

    /// Podnest itself is backed up soon after it, because only its own backup holds the note.
    async fn note(&self, service_id: &str, backup_id: &str) -> Result<()> {
        let cx = &self.engine.cx;
        let tx = cx.db.begin_write().await?;
        hold_data(&tx, service_id, backup_id).await?;
        let plans = backup_plans::Entity::find()
            .filter(backup_plans::Column::ServiceId.is_null())
            .filter(backup_plans::Column::Enabled.eq(true))
            .all(&*tx)
            .await?;
        for store_id in plans.into_iter().map(|plan| plan.store_id).collect::<BTreeSet<_>>() {
            let mut own = backups::Entity::find()
                .filter(backups::Column::ServiceId.is_null())
                .filter(backups::Column::StoreId.eq(&store_id))
                .all(&*tx)
                .await?;
            own.retain(is_own);
            // One that has not begun holds the note too.
            if own.iter().any(|row| row.state == BackupState::Queued) {
                continue;
            }
            let last = own.iter().filter(|row| row.plan_id.is_none() && row.expires_at.is_some());
            let last = last.filter_map(|row| created_at_ms(&row.id)).max();
            let next = last.map_or(0, |last| last + NOTE_EVERY_MS - cx.clock.now_ms());
            let new = NewBackup {
                service_id: PODNEST.to_owned(),
                part: None,
                store_id,
                // It does not count for the plan, so it pushes out none of the older ones.
                plan_id: None,
                reason: BackupReason::Schedule,
                expires_at: Some(cx.clock.now_ms() + KEEP_NOTE_MS),
            };
            enqueue_later(cx, &tx, new, next.max(NOTE_AFTER_MS)).await?;
        }
        tx.commit().await
    }

    /// Ends commands that an earlier try left in the container of a database. Some have the whole copy
    /// there, so they go on without engine, in the middle of what comes next. The caller has
    /// `databases::hold`.
    pub(super) async fn end_old_work(&self, service: &services::Model) -> Result<()> {
        if has_files(service) {
            // Its helper is removed before each use.
            return Ok(());
        }
        let restarted = async {
            let databases = self.databases(&service.id).await?.0;
            databases.take_down(&service.id).await?;
            databases.apply_held(&service.id).await?;
            self.source(&service.id).await?.wait().await
        };
        restarted.await.map_err(|error| {
            let reason = sentence(&error);
            Error::conflict(format!("The database could not be restarted: {reason}"))
        })
    }

    /// The same, if the queue gave up the last restore of this service: nobody ended its command.
    async fn end_given_up(&self, service: &services::Model) -> Result<()> {
        let ended = [JobState::Done, JobState::Failed, JobState::Canceled];
        let last = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::GroupKey.eq(&service.id))
            .filter(jobs::Column::State.is_in(ended))
            .order_by_desc(jobs::Column::Id)
            .one(self.engine.cx.db.read())
            .await?;
        let error = last.and_then(|job| job.error).unwrap_or_default();
        if !error.starts_with(INTERRUPTED) {
            return Ok(());
        }
        let _held = databases::hold(&service.id).await;
        self.end_old_work(service).await
    }

    async fn fill(&self, service: &services::Model, backup_id: &str) -> Result<()> {
        if has_files(service) {
            return self.load_project(&service.id, self.read(backup_id).await?).await;
        }
        let source = self.source(&service.id).await?;
        let loaded = source.load_within(self.read(backup_id).await?, self.limits).await;
        let Err(NotLoaded { error, overdue }) = loaded else { return Ok(()) };
        if overdue {
            // The command may still wait there, and would go on in the middle of what comes next.
            if let Err(failed) = self.end_old_work(service).await {
                let (error, failed) = (sentence(&error), sentence(&failed));
                return Err(Error::conflict(format!("{error} {failed}")));
            }
        }
        Err(error)
    }

    /// Everything that can go wrong before the data changes.
    async fn prepare(
        &self,
        backup: &backups::Model,
        service: &services::Model,
        before_id: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<()> {
        if backup.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be restored."));
        }
        // Reads all of it. A damaged file must not be found out about halfway.
        let unread =
            |reason: String| Error::conflict(format!("The backup could not be read: {reason}"));
        let part = match &backup.part {
            Some(part) => {
                let part = self.in_project(service, part).await?;
                self.fits_part(&backup.id, &part).await?;
                Some(part)
            }
            None => None,
        };
        let read = async {
            let data = self.read(&backup.id).await;
            let mut data = data.map_err(|error| unread(error.public_message()))?;
            if part.is_none() && has_files(service) {
                data = files_in(data).await?;
            }
            copy(&mut data, &mut sink()).await.map_err(|error| unread(error.to_string()))
        };
        timeout(self.limits.longest, read).await.map_err(|_| self.limits.too_long())??;
        if part.is_none() && has_files(service) {
            self.check_volumes(service, backup).await?;
        }
        if let Some(before_id) = before_id {
            self.make(before_id, stop).await.map_err(|error| {
                let reason = sentence(&error);
                Error::conflict(format!("The data of now could not be saved first: {reason}"))
            })?;
        }
        // Most databases fill a second copy first.
        let host = if let Some(part) = part {
            part.host
        } else if has_files(service) {
            // Again, because the copy of the data of now may be on the same disk.
            self.check_volumes(service, backup).await?;
            self.engine.host(&service.server_id).await?
        } else {
            self.source(&service.id).await?.host
        };
        check_room(&*host).await
    }

    /// The queue gives a job up after two crashes. The person must know what that means for a
    /// restore, because then nobody puts the data back.
    pub(super) async fn explain_given_up(&self, tx: &WriteTx) -> Result<()> {
        let given_up = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(given_up())
            .all(&**tx)
            .await?;
        for job in given_up {
            let end = if job.payload.0["before_id"].is_string() { STILL_SAVED } else { "" };
            let mut error = job.error.clone().unwrap_or_default();
            error += " It may hold only a part of the data now.";
            let service = match &job.group_key {
                Some(id) if job.payload.0["handler"] == RESTORE => {
                    services::Entity::find_by_id(id).one(&**tx).await?
                }
                _ => None,
            };
            let mut parts = vec![error.as_str(), end];
            // The rest of the project ran on, and its files are as they were.
            let of_part = job.payload.0["part"].is_string();
            if let Some(service) = service.filter(|service| !of_part && has_files(service)) {
                self.switch_off(tx, service).await?;
                parts.push(STAYS_OFF);
            }
            parts.retain(|part| !part.is_empty());
            let error = parts.join(" ");
            let mut job = job.into_active_model();
            job.error = Set(Some(error));
            job.update(&**tx).await?;
        }
        Ok(())
    }
}

impl Source {
    /// Puts this data in place of what is there, and checks that the database can read all of it. If
    /// that fails, the command may still wait in the container, so remove or restart it.
    pub async fn load(&self, data: BoxRead) -> Result<()> {
        self.load_within(data, LIMITS).await.map_err(|failed| failed.error)
    }

    pub(super) async fn load_within(
        &self,
        mut data: BoxRead,
        limits: Limits,
    ) -> std::result::Result<(), NotLoaded> {
        let (engine, spec) = (&self.database.engine, &self.database.spec);
        // The first piece comes before the command starts, so that a store that does not answer
        // changes nothing.
        let mut first = vec![0; 64 * 1024];
        let count = tokio::io::AsyncReadExt::read(&mut data, &mut first).await;
        let count = count.map_err(Error::from)?;
        first.truncate(count);
        let data = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(first), data);
        let command = engine.restore(spec);
        let moved = Arc::new(AtomicU64::new(0));
        let work = async {
            let data = counted(Box::pin(data), moved.clone());
            let mut output = self.host.exec_stream_with(&spec.name, &command, Some(data)).await?;
            let loaded = copy(&mut output, &mut sink()).await;
            loaded.map_err(|error| Error::conflict(self.clean(&error.to_string())))?;
            self.wait().await?;
            let out = self.host.exec_with(&spec.name, &engine.check(spec)).await?;
            if out.exit_code != 0 {
                let reason = self.clean(&String::from_utf8_lossy(&out.err));
                let error = format!("The data cannot be read afterwards: {reason}");
                return Err(Error::conflict(error));
            }
            Ok(())
        };
        match limits.watch(&*self.host, &spec.name, &moved, work).await {
            Ok(loaded) => Ok(loaded?),
            Err(Overdue { error, still: false }) => Err(NotLoaded { error, overdue: true }),
            Err(Overdue { error, still: true }) => {
                let error = Error::conflict(format!("{} {LOCKED}", error.public_message()));
                Err(NotLoaded { error, overdue: true })
            }
        }
    }

    /// Some databases restart to load a copy.
    pub(super) async fn wait(&self) -> Result<()> {
        let (start, spec) = (Instant::now(), &self.database.spec);
        let ready = self.database.engine.ready(spec);
        loop {
            // It may be between two starts, so an error here only means "not yet".
            if self.host.exec_with(&spec.name, &ready).await.is_ok_and(|out| out.exit_code == 0) {
                return Ok(());
            }
            if start.elapsed() >= PATIENCE {
                return Err(Error::conflict("The database does not answer after the restore."));
            }
            sleep(ASK_EVERY).await;
        }
    }
}

/// Only the very end counts, because an error can quote a row.
fn is_unchanged(error: &Error) -> bool {
    error.public_message().trim_end().ends_with(UNCHANGED)
}

/// So that another sentence can follow.
pub(super) fn sentence(error: &Error) -> String {
    let text = error.public_message();
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.to_owned() } else { format!("{text}.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_an_error_says_that_nothing_was_changed() {
        assert!(is_unchanged(&Error::conflict("It is too large. Nothing was changed.\n")));
        let quoted = "ERROR 1064 (42000) at line 9: near 'Nothing was changed.' at line 1";
        assert!(!is_unchanged(&Error::conflict(quoted)));
    }

    #[test]
    fn a_lock_says_nothing_about_the_data() {
        for (reason, locked) in [
            ("ERROR 1205 (HY000) at line 1: Lock wait timeout exceeded; try restarting", true),
            ("pg_restore: error: ERROR:  canceling statement due to lock timeout\nmore", true),
            ("ERROR:  invalid input\nCONTEXT:  COPY logs, line 1: \"due to lock timeout\"", false),
            ("ERROR 1064 (42000) at line 1: You have an error in your SQL syntax", false),
        ] {
            let NotLoaded { error, overdue } = Error::conflict(reason).into();
            assert_eq!(overdue, locked, "{reason}");
            assert_eq!(error.public_message().ends_with(LOCKED), locked, "{reason}");
        }
    }
}
