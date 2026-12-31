use std::time::Duration;

use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{backups, jobs},
    kinds::{BackupState, JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

use super::{Backups, BoxRead, Source, make::check_room};
use crate::databases;

const PATIENCE: Duration = Duration::from_secs(180);
const ASK_EVERY: Duration = Duration::from_millis(500);
const STILL_SAVED: &str = "The data from right before is still saved as a backup, so restore that \
                           one.";

/// A restore that did not work.
pub struct Failed {
    pub error: Error,
    /// Whether the database holds what it held before the restore.
    pub kept: bool,
}

impl Backups<'_> {
    /// Replaces the data of a database with that of a backup.
    ///
    /// Nothing is touched before the data of now is saved as `before_id`, and the whole backup was
    /// read once and found intact. If the restore then fails anyway, the data of now is put back.
    ///
    /// After a crash it runs `again`. The copy from before is then already there, and is not made a
    /// second time, because the database may be half restored by now. For the same reason, the copy
    /// is put back whatever goes wrong in the second try.
    pub async fn restore(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        again: bool,
        stop: &CancellationToken,
    ) -> Result<()> {
        self.try_restore(backup_id, before_id, again, stop).await.map_err(|failed| failed.error)
    }

    /// Like `restore`. If it fails, it says what became of the data.
    pub async fn try_restore(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        again: bool,
        stop: &CancellationToken,
    ) -> std::result::Result<(), Failed> {
        // Before this try has done anything.
        let early = |error| Failed { error, kept: !again };
        let row = self.find(backup_id).await.map_err(early)?;
        let missing = || early(Error::not_found("database"));
        let service_id = row.service_id.as_deref().ok_or_else(missing)?;
        let half = match before_id {
            Some(id) => self.find(id).await.map_err(early)?.state == BackupState::Done,
            None => again,
        };
        let prepared = tokio::select! {
            prepared = self.prepare(&row, before_id, stop) => prepared,
            () = stop.cancelled() => {
                let error = Error::conflict("The restore was stopped.");
                return Err(Failed { error, kept: !half });
            }
        };
        // From here on it is not stopped halfway, because that is worse than any end. A repair must
        // not touch the container either, which may stop on purpose.
        let _held = databases::hold(service_id).await;
        let error = match prepared {
            Ok(()) => match self.load(service_id, backup_id).await {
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
            None => "The data from before was not saved, and the database may now hold only a \
                     part of the data."
                .to_owned(),
            Some(before_id) => match self.load(service_id, before_id).await {
                Ok(()) => {
                    kept = true;
                    "The database has its data from right before again.".to_owned()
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

    pub(super) async fn load(&self, service_id: &str, backup_id: &str) -> Result<()> {
        self.source(service_id).await?.load(self.read(backup_id).await?).await
    }

    /// Everything that can go wrong before the data changes.
    async fn prepare(
        &self,
        backup: &backups::Model,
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
        let service_id = backup.service_id.as_deref().unwrap_or_default();
        // Most databases fill a second copy first.
        check_room(&*self.source(service_id).await?.host).await
    }

    /// The queue gives a job up after two crashes. The person must know what that means for a
    /// restore, because then nobody puts the data back.
    pub(super) async fn explain_given_up(&self, tx: &WriteTx) -> Result<()> {
        let given_up = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::State.eq(JobState::Failed))
            .filter(jobs::Column::Error.starts_with("It was interrupted"))
            .filter(jobs::Column::Error.ends_with("so it was stopped."))
            .all(&**tx)
            .await?;
        for job in given_up {
            let end = if job.payload.0["before_id"].is_string() { STILL_SAVED } else { "" };
            let error = job.error.clone().unwrap_or_default();
            let mut job = job.into_active_model();
            let error = format!("{error} The database may hold only a part of the data. {end}");
            job.error = Set(Some(error.trim_end().to_owned()));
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
    async fn wait(&self) -> Result<()> {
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
