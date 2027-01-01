//! Updates a database to another version of its program.
//!
//! A new main version cannot read the files of an old one, so the data goes through the database's own
//! copy. First everything is tried while the database runs: a fresh backup goes into the new version,
//! in a container without a network. Only then the database goes offline, and its data goes straight
//! into a new volume. The old volume is only read.
//!
//! Which version counts changes in one transaction, after the new volume holds everything. engine can
//! be killed at any point before: the next `apply` starts the old version with the old volume.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use podnest_actions::areas::{
    backups::trial_of,
    databases::{UPGRADE, Upgrade, volume_in_use},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{entities::services, queue::JobKind};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::{
    Backups, Source,
    restore::sentence,
    verify::{LOOK_AT_DISK_EVERY, check_disk, memory, name, no_room, note_errors, remove},
};
use crate::{
    databases::{Databases, Moving, OpenDatabase},
    work::Handler,
};

/// How long a database may take to list what a copy leaves out.
const LIST_WITHIN: Duration = Duration::from_secs(120);
const LET_GO: Duration = Duration::from_secs(10);

inventory::submit! {
    Handler {
        kind: JobKind::Upgrade,
        name: UPGRADE,
        run: |engine, job, stop| Box::pin(async move {
            let next: Upgrade = serde_json::from_value(job.payload).internal()?;
            Backups::new(&engine).upgrade(&next, &stop).await
        }),
    }
}

impl Backups<'_> {
    /// Can be called again after it was interrupted.
    pub async fn upgrade(&self, next: &Upgrade, stop: &CancellationToken) -> Result<()> {
        let id = &next.service_id;
        let service = self.service(id).await?;
        let (databases, host) = self.databases(id).await?;
        let old = volume_in_use(self.engine.cx.db.read(), &service).await?;
        if old.id == next.volume_id {
            // engine was killed right after the new version counted.
            let tx = self.engine.cx.db.begin_write().await?;
            next.apply_later(&self.engine.cx, &tx).await?;
            return tx.commit().await;
        }
        // Its last settings and password count for both versions.
        databases.apply(id).await?;
        self.remove_new(next, &databases).await?;
        let limit = stop.child_token();
        let tried = async {
            refuse_left_out(&self.source(id).await?).await?;
            self.make(&next.before_id, &limit).await?;
            self.try_version(next, &service, &limit).await
        };
        let mut tried = Box::pin(tried);
        let tried = tokio::select! {
            tried = &mut tried => tried,
            () = sleep(self.limits.longest) => {
                limit.cancel();
                timeout(LET_GO, &mut tried).await.ok();
                Err(self.limits.too_long())
            }
        };
        if let Err(error) = tried {
            return Err(Error::conflict(format!("{} So nothing was changed.", sentence(&error))));
        }
        let size = self.find(&next.before_id).await?.size_bytes.unwrap_or_default();
        check_disk(&*host, size.try_into().unwrap_or_default()).await?;

        // From here on it is not stopped halfway. A repair must not start the old version meanwhile.
        let _held = Moving::new(id).await;
        let copied = self.copy_into_new(next, &service, &databases).await;
        // Whether apps may have reached the new version.
        let mut ran = false;
        let error = match copied {
            Ok(()) => match databases.apply_held(id).await {
                Ok(()) => return Ok(()),
                // Such as a new password that it does not take.
                Err(error) if databases.answers(id).await? => {
                    let error = sentence(&error);
                    return Err(Error::conflict(format!(
                        "The new version runs with all the data, but something is left to do: {error}"
                    )));
                }
                Err(error) => {
                    ran = databases.has_container(id).await?;
                    databases.take_down(id).await?;
                    let tx = self.engine.cx.db.begin_write().await?;
                    next.take_back(&self.engine.cx, &tx, &old.id).await?;
                    tx.commit().await?;
                    error
                }
            },
            Err(error) => error,
        };
        let mut error = sentence(&error);
        if ran {
            // A slow answer is no proof that no app has saved anything.
            error.push_str(" What the new version may have saved is kept for 7 days.");
        } else if let Err(error) = self.remove_new(next, &databases).await {
            // It is in the bin, so it goes later.
            tracing::warn!("the new volume of {id} could not be removed: {error}");
        }
        let end = match databases.apply_held(id).await {
            Ok(()) => "The old version runs again, with all its data.".to_owned(),
            Err(error) => format!(
                "The old version has all its data, but does not start yet: {}",
                sentence(&error)
            ),
        };
        Err(Error::conflict(format!("The update did not work: {error} {end}")))
    }

    /// Afterwards the new version counts, and neither of the two runs.
    async fn copy_into_new(
        &self,
        next: &Upgrade,
        service: &services::Model,
        databases: &Databases,
    ) -> Result<()> {
        let (cx, id) = (&self.engine.cx, &next.service_id);
        let host = self.engine.host(&service.server_id).await?;
        let tx = cx.db.begin_write().await?;
        let volume = next.save_volume(cx, &tx).await?;
        tx.commit().await?;

        let trial = trial_of(&next.before_id);
        let OpenDatabase { engine, mut spec } = databases.open(id).await?;
        spec.name = name(&trial);
        spec.volume.clone_from(&volume.id);
        spec.version.clone_from(&next.version);
        spec.memory_mb = memory(&*host, spec.memory_mb).await?;
        spec.tls = None;
        let new = Source { host: host.clone(), database: OpenDatabase { engine, spec } };
        // Nobody can stop it from here on.
        new.start_empty(id, &trial, next.image.clone(), &CancellationToken::new()).await?;
        databases.check_place(&new.database, &volume.id).await?;

        let old = Source { host: host.clone(), database: databases.start_alone(id).await? };
        // Hours may have passed since the first look.
        refuse_left_out(&old).await?;
        let cut_off = Arc::new(AtomicBool::new(false));
        let data = note_errors(old.dump().await?, cut_off.clone());
        tokio::select! {
            loaded = new.load_within(data, self.limits) => loaded.map_err(|failed| failed.error)?,
            error = no_room(&*host, LOOK_AT_DISK_EVERY) => return Err(error),
        }
        if cut_off.load(Ordering::Relaxed) {
            return Err(Error::conflict("The old version did not give all its data."));
        }
        databases.mark(&new.database, &volume).await?;
        databases.stop_and_remove(&new.database.spec.name).await?;
        databases.take_down(id).await?;
        let tx = cx.db.begin_write().await?;
        next.finish(cx, &tx).await?;
        tx.commit().await
    }

    /// Whatever is there of the new version, which nothing uses yet.
    async fn remove_new(&self, next: &Upgrade, databases: &Databases) -> Result<()> {
        let service = self.service(&next.service_id).await?;
        if volume_in_use(self.engine.cx.db.read(), &service).await?.id == next.volume_id {
            return Err(Error::conflict("The new volume is in use."));
        }
        let host = self.engine.host(&service.server_id).await?;
        databases.stop_and_remove(&name(&trial_of(&next.before_id))).await?;
        remove(&*host, &trial_of(&next.before_id)).await?;
        host.remove_volume(&next.volume_id).await?;
        let tx = self.engine.cx.db.begin_write().await?;
        next.forget_volume(&tx).await?;
        tx.commit().await
    }
}

/// Other databases and users in the same server would be lost without a word.
async fn refuse_left_out(source: &Source) -> Result<()> {
    let OpenDatabase { engine, spec } = &source.database;
    let Some(command) = engine.left_out(spec) else { return Ok(()) };
    let out = timeout(LIST_WITHIN, source.host.exec_with(&spec.name, &command))
        .await
        .map_err(|_| Error::conflict("The database does not say what else is in it."))??;
    if out.exit_code != 0 {
        let reason = source.clean(&String::from_utf8_lossy(&out.err));
        return Err(Error::conflict(format!("Its contents could not be listed: {reason}")));
    }
    let all = String::from_utf8_lossy(&out.out);
    let mut lines: Vec<_> = all.lines().filter(|line| !line.trim().is_empty()).collect();
    let more = lines.len().saturating_sub(5);
    lines.truncate(5);
    if lines.is_empty() {
        return Ok(());
    }
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    Err(Error::conflict(format!(
        "Somebody made more in it than Podnest copies: {}{more}. An update would lose that. Move it \
         into a database of its own and delete it here first.",
        lines.join(", ")
    )))
}
