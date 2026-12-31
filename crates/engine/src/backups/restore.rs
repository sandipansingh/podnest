use std::time::Duration;

use podnest_core::{Error, Result};
use podnest_db::kinds::BackupState;
use tokio::{
    io::{copy, sink},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

use super::{Backups, BoxRead, Source, make::check_room};

const PATIENCE: Duration = Duration::from_secs(180);
const ASK_EVERY: Duration = Duration::from_millis(500);

impl Backups<'_> {
    /// Replaces the data of a database with that of a backup.
    ///
    /// Nothing is touched before the data of now is saved as `before_id`, and the whole backup was
    /// read once and found intact. If the restore then fails anyway, the data of now is put back.
    /// After a crash it runs again. The copy from before is then already there, and is not made a
    /// second time, because the database may be half restored by now.
    pub async fn restore(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<()> {
        let source = tokio::select! {
            ready = self.prepare(backup_id, before_id, stop) => ready?,
            () = stop.cancelled() => return Err(Error::conflict("The restore was stopped.")),
        };
        // From here on it is not stopped halfway, because that is worse than any end.
        let Err(error) = source.load(self.read(backup_id).await?).await else { return Ok(()) };
        let Some(before_id) = before_id else {
            return Err(Error::conflict(format!(
                "The backup could not be restored: {} The data from before was not saved.",
                sentence(&error)
            )));
        };
        let back = async { source.load(self.read(before_id).await?).await }.await;
        let end = match back {
            Ok(()) => "The database has its data from right before again.".to_owned(),
            Err(error) => format!(
                "Putting the data from right before back failed too: {} It is still saved as a \
                 backup, so try to restore that one.",
                sentence(&error)
            ),
        };
        Err(Error::conflict(format!(
            "The backup could not be restored: {} {end}",
            sentence(&error)
        )))
    }

    /// Everything that can go wrong before the data changes.
    async fn prepare(
        &self,
        backup_id: &str,
        before_id: Option<&str>,
        stop: &CancellationToken,
    ) -> Result<Source> {
        let row = self.find(backup_id).await?;
        let service_id = row.service_id.as_deref().ok_or_else(|| Error::not_found("database"))?;
        if row.state != BackupState::Done {
            return Err(Error::conflict("This backup is not complete, so it cannot be restored."));
        }
        // Reads all of it. A damaged file must not be found out about halfway.
        let unread = |reason: String| {
            Error::conflict(format!(
                "The backup could not be read, so nothing was changed: {reason}"
            ))
        };
        let data = self.read(backup_id).await;
        let mut data = data.map_err(|error| unread(error.public_message()))?;
        copy(&mut data, &mut sink()).await.map_err(|error| unread(error.to_string()))?;
        if let Some(before_id) = before_id {
            self.make(before_id, stop).await.map_err(|error| {
                Error::conflict(format!(
                    "The data of now could not be saved first, so nothing was changed: {}",
                    sentence(&error)
                ))
            })?;
        }
        let source = self.source(service_id).await?;
        // Most databases fill a second copy first.
        check_room(&*source.host).await?;
        Ok(source)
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
        let mut output = self.host.exec_stream(&spec.name, &command, Some(Box::pin(data))).await?;
        let failed = |error: std::io::Error| Error::conflict(self.clean(&error.to_string()));
        copy(&mut output, &mut sink()).await.map_err(failed)?;
        self.wait().await?;
        let out = self.host.exec(&spec.name, &engine.check(spec)).await?;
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
            if self.host.exec(&spec.name, &ready).await.is_ok_and(|out| out.exit_code == 0) {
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
fn sentence(error: &Error) -> String {
    let text = error.public_message();
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.to_owned() } else { format!("{text}.") }
}
