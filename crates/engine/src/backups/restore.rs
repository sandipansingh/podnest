use std::time::Duration;

use podnest_actions::areas::backups::RESTORE;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{backups, jobs, services},
    kinds::{BackupState, JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
};
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

use super::{
    Backups, BoxRead, Source,
    make::check_room,
    project::{has_files, kind_name},
};
use crate::databases;

const PATIENCE: Duration = Duration::from_secs(180);
const ASK_EVERY: Duration = Duration::from_millis(500);
const STILL_SAVED: &str = "The data from right before is still saved as a backup, so restore that \
                           one.";

const STAYS_OFF: &str = "It stays stopped, because its files may not be complete. Start it when they \
                         are right again.";

/// Restores that the queue gave up after two crashes, until `explain_given_up` has seen them.
fn given_up() -> Condition {
    Condition::all()
        .add(jobs::Column::State.eq(JobState::Failed))
        .add(jobs::Column::Error.starts_with("It was interrupted"))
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
        if !has_files(&service) {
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
        let what = kind_name(service);
        let half = match before_id {
            Some(id) => self.find(id).await.map_err(early)?.state == BackupState::Done,
            None => again,
        };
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
        let error = match prepared {
            Ok(()) => match self.load(service, &row.id).await {
                Ok(()) => return Ok(()),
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
            Some(before_id) => match self.load(service, before_id).await {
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

    pub(super) async fn load(&self, service: &services::Model, backup_id: &str) -> Result<()> {
        if has_files(service) {
            return self.load_project(&service.id, self.read(backup_id).await?).await;
        }
        self.source(&service.id).await?.load(self.read(backup_id).await?).await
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
        let data = self.read(&backup.id).await;
        let mut data = data.map_err(|error| unread(error.public_message()))?;
        copy(&mut data, &mut sink()).await.map_err(|error| unread(error.to_string()))?;
        if let Some(before_id) = before_id {
            self.make(before_id, stop).await.map_err(|error| {
                let reason = sentence(&error);
                Error::conflict(format!("The data of now could not be saved first: {reason}"))
            })?;
        }
        // Most databases fill a second copy first.
        let host = if has_files(service) {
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
            if let Some(service) = service.filter(has_files) {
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
    /// Puts this data in place of what is there, and checks that the database can read all of it.
    pub async fn load(&self, mut data: BoxRead) -> Result<()> {
        let (engine, spec) = (&self.database.engine, &self.database.spec);
        // The first piece comes before the command starts, so that a store that does not answer
        // changes nothing.
        let mut first = vec![0; 64 * 1024];
        let count = tokio::io::AsyncReadExt::read(&mut data, &mut first).await?;
        first.truncate(count);
        let data = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(first), data);
        let command = engine.restore(spec);
        let mut output =
            self.host.exec_stream_with(&spec.name, &command, Some(Box::pin(data))).await?;
        let failed = |error: std::io::Error| Error::conflict(self.clean(&error.to_string()));
        copy(&mut output, &mut sink()).await.map_err(failed)?;
        self.wait().await?;
        let out = self.host.exec_with(&spec.name, &engine.check(spec)).await?;
        if out.exit_code != 0 {
            let reason = self.clean(&String::from_utf8_lossy(&out.err));
            return Err(Error::conflict(format!("The data cannot be read afterwards: {reason}")));
        }
        Ok(())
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

/// So that another sentence can follow.
pub(super) fn sentence(error: &Error) -> String {
    let text = error.public_message();
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.to_owned() } else { format!("{text}.") }
}
