//! Fills the database of a preview with a copy of the real data in which everything personal is
//! hidden.
//!
//! The newest backup is loaded into a container without a network, which nobody else can reach. The
//! data is hidden and checked there. Only then is it copied into the database of the preview, whose
//! app is not even built before that.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use podnest_actions::areas::{
    databases::connection,
    previews::{Copied, DATA, DataJob, DataState, copied, data_done, newest_backup},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::queue::{Job, JobKind};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::mask::{Rules, hide, size};
use crate::{
    Engine,
    backups::{Backups, Source, verify::note_errors},
    databases::{self, Databases},
    host::RESERVED_BYTES,
    work::Handler,
};

/// Whoever holds a database longer than this does not keep all other checks of the server waiting.
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

/// A server checks one backup at a time, for all teams, and this work stands in the same line.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// How long the parts may take to end by themselves after that.
const LET_GO: Duration = Duration::from_secs(60);

inventory::submit! {
    Handler {
        kind: JobKind::Verify,
        name: DATA,
        run: |engine, job, stop| Box::pin(async move { fill(&engine, &job, &stop, LONGEST).await }),
    }
}

/// `longest` is the limit for all of the work.
pub async fn fill(
    engine: &Engine,
    job: &Job,
    stop: &CancellationToken,
    longest: Duration,
) -> Result<()> {
    let job: DataJob = serde_json::from_value(job.payload.clone()).internal()?;
    let copied = copied(engine.cx.db.read(), &job.copy_id).await?;
    let Some(Copied { from, database_id: Some(own), state: DataState::Waiting, .. }) = copied
    else {
        return Ok(());
    };
    let limit = stop.child_token();
    let work = async {
        let backup = newest_backup(engine.cx.db.read(), &from.database_id).await?;
        let backup = backup.ok_or_else(|| {
            Error::conflict("The database has no finished backup. Make one, then try again.")
        })?;
        // A person may have removed it.
        let removed = |_| Error::conflict("The database of the preview was removed.");
        let (_, place) = connection(engine.cx.db.read(), &own).await.map_err(removed)?;
        let host = engine.host(&place.server_id).await?;
        let shell = databases::shell(engine, &place.server_id, host.clone()).await?;
        let databases = Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host);
        let databases = databases.with_shell(shell);
        databases.apply(&own).await?;
        let _hold = timeout(LONGEST_WAIT, databases::hold(&own))
            .await
            .map_err(|_| Error::conflict("The database of the preview is busy."))?;
        let backups = Backups::new(engine);
        let target = backups.source(&own).await?;
        let rules = Rules { keep: &from.keep, hide: &from.hide };
        // What goes wrong before this can repeat a row of the real data, so it is not shown.
        let hidden = backups.on_a_copy(&backup.id, &job.trial, &limit, |copy| async move {
            Ok(move_hidden(&copy, &target, &place.engine, rules).await)
        });
        match hidden.await {
            Ok(moved) => moved,
            Err(error) => {
                tracing::warn!("the data of {} is not ready: a backup was not loaded", job.copy_id);
                // An internal one says nothing to people anyway.
                Err(match error {
                    Error::Internal(error) => Error::Internal(error),
                    _ => Error::conflict(
                        "The newest backup of the database could not be loaded, or the server has \
                         too little free disk space for it. Check it on the page of the database.",
                    ),
                })
            }
        }
    };
    let mut work = Box::pin(work);
    let done = tokio::select! {
        done = &mut work => done,
        () = sleep(longest) => {
            // It removes the container itself. If it cannot, the next look at old checks does.
            limit.cancel();
            timeout(LET_GO, &mut work).await.ok();
            Err(Error::conflict("Hiding the data took too long, so it was stopped."))
        }
    };
    drop(work);
    let failed = done.err();
    if stop.is_cancelled() {
        // It was closed, or runs again after a restart.
        return failed.map_or(Ok(()), Err);
    }
    data_done(&engine.cx, &job.copy_id, failed.as_ref().map(Error::public_message)).await?;
    match failed {
        Some(error @ Error::Internal(_)) => Err(error),
        _ => Ok(()),
    }
}

/// Hides the data of this copy, and loads the result into the database of the preview. The live
/// databases and sites must not run out of space because of it: `on_a_copy` watches that meanwhile.
async fn move_hidden(copy: &Source, target: &Source, kind: &str, rules: Rules<'_>) -> Result<()> {
    let full = || {
        Error::conflict(
            "The server has too little free disk space for a copy of the data. Free some space, \
             then try again.",
        )
    };
    // Hiding writes every row once more, and loading does it again.
    let needed = RESERVED_BYTES.saturating_add(size(copy, kind).await?);
    let room = async || Ok::<_, Error>(copy.host.disk().await?.free_bytes >= needed);
    if !room().await? {
        return Err(full());
    }
    hide(copy, kind, rules).await?;
    if !room().await? {
        return Err(full());
    }
    let failed = Arc::new(AtomicBool::new(false));
    let dump = note_errors(copy.dump().await?, failed.clone());
    // Loading may take an end for the whole, also if the copy was cut off.
    if target.load(dump).await.is_err() || failed.load(Ordering::Relaxed) {
        return Err(Error::conflict(
            "The hidden data could not be loaded into the database of the preview. A column \
             that stays may belong to one that is hidden.",
        ));
    }
    Ok(())
}
