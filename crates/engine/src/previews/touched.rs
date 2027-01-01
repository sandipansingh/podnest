//! Looks whether a pull request changes what an app watches, before it gets a preview. Only for apps
//! that want this: several of them can come from one repository.

use std::time::Duration;

use podnest_actions::{
    Actor,
    areas::{
        previews::{PULL, PullJob, SKIP_PREVIEW, Wanted},
        services::{Found, SourceSpec},
    },
};
use podnest_core::{OrInternal, Result};
use podnest_db::queue::{Job, JobKind};
use tokio::time::timeout;

use crate::{
    Engine,
    build::{common, differ, newest, says},
    deploy::source::{address, reach},
    work::Handler,
};

/// Large hosts take a moment until every one of their machines knows a new commit.
const AGAIN_MS: [i64; 2] = [3_000, 10_000];

/// All of one look. The jobs of other teams wait for the same few places.
const LONGEST: Duration = Duration::from_secs(2 * 60);

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: PULL,
        run: |engine, job, _| Box::pin(async move { look(&engine, job).await }),
    }
}

async fn look(engine: &Engine, job: Job) -> Result<()> {
    let id = job.id;
    let job: PullJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    // It may be gone or changed since the message.
    let Ok(found) = Found::find_active(db, &job.service_id).await else { return Ok(()) };
    let Some(source) = SourceSpec::find(db, &job.service_id).await? else { return Ok(()) };
    let wanted = Wanted::read(db, &job.service_id).await?;
    if !wanted.pulls || !wanted.takes(&job.pull) {
        return Ok(());
    }
    if wanted.only_touched && !source.watch_paths.is_empty() {
        // One preview too many is better than one that is missing.
        match timeout(LONGEST, touches(engine, &found, &source, &job)).await {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return Ok(()),
            Err(_) => tracing::warn!("comparing pull request {} took too long", job.pull.number),
            Ok(Err(error)) => {
                if let Some(wait) = AGAIN_MS.get(job.tries) {
                    let at = engine.cx.clock.now_ms() + wait;
                    return job.again(&engine.cx, &id, at).await;
                }
                tracing::warn!("could not compare pull request {}: {error}", job.pull.number);
            }
        }
    }
    job.make(&engine.cx, &Actor::system("git"), &id).await.map(drop)
}

/// Whether the pull request itself changed something there. What others changed in its target since
/// does not count.
async fn touches(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    job: &PullJob,
) -> Result<bool> {
    let (url, reach) = (address(engine, found, source).await?, reach(engine, found).await?);
    let commit = &job.pull.commit;
    if says(&url, commit, &SKIP_PREVIEW, reach).await? {
        return Ok(false);
    }
    let into = newest(&url, Some(&job.pull.into), reach).await?.id;
    let start = common(&url, &into, commit, reach).await?;
    differ(&url, &start, commit, &source.watch_paths, reach).await
}
