//! Previews of branches without a pull request. What the host itself lists counts, never a message.

use podnest_actions::{
    Actor,
    areas::{
        previews::{
            BRANCHES, BranchJob, ClosePreview, UpdatePreview, Wanted, all_details,
            open_of_branches, save_job,
        },
        services::{Found, SourceSpec},
    },
    run,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::previews,
    queue::{Job, JobKind},
};

use crate::{
    Engine,
    build::{Commit, heads},
    deploy::source::{address, reach},
    git::AGAIN_MS,
    work::{Every, Handler},
};

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: BRANCHES,
        run: |engine, job, _| Box::pin(async move { look(&engine, job).await }),
    }
}

// Not every host tells about a deleted branch, and a message can get lost.
inventory::submit! {
    Every {
        name: "previews.branches",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { look_at_all(&engine).await }),
    }
}

/// How long a branch must be missing before its preview is removed. The machines of a large host do
/// not all know the same at the same moment.
const MISSING_MS: i64 = 10_000;

async fn look(engine: &Engine, job: Job) -> Result<()> {
    let job: BranchJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    // It may be gone or changed since the push.
    let Ok(found) = Found::find_active(db, &job.service_id).await else { return Ok(()) };
    if !Wanted::read(db, &job.service_id).await?.branches.on {
        return Ok(());
    }
    let Some(source) = SourceSpec::find(db, &job.service_id).await? else { return Ok(()) };
    let list = async {
        heads(&address(engine, &found, &source).await?, reach(engine, &found).await?).await
    };
    let (main, heads) = match list.await {
        Ok(list) => list,
        Err(error) => {
            return if job.branch.is_some() && again(engine, &found, job).await? {
                Ok(())
            } else {
                Err(error)
            };
        }
    };
    let mut open = open_of_branches(&engine.cx).await?;
    open.retain(|row| row.service_id == job.service_id);
    let Some(branch) = &job.branch else {
        return look_at_open(engine, &found, &source, job, open, &heads).await;
    };
    // With a pattern for tags, the app itself follows no branch.
    let own = source.branch.as_ref().or(main.as_ref());
    if source.tag_pattern.is_none() && own == Some(branch) {
        return Ok(());
    }
    let Some(newest) = heads.iter().find(|head| head.branch == *branch) else {
        return again(engine, &found, job).await.map(drop);
    };
    let known = job.commit.as_ref().is_none_or(|commit| *commit == newest.id);
    let old = open.iter().find(|row| row.branch == *branch);
    if known || commit_of(engine, old).await?.as_ref() != Some(&newest.id) {
        let title = job.message.as_deref().filter(|_| known).unwrap_or_default();
        update(engine, &found, &source, newest, title).await?;
    }
    if !known {
        again(engine, &found, job).await?;
    }
    Ok(())
}

/// Closes the previews of branches that are gone, and brings the others up to date.
async fn look_at_open(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    job: BranchJob,
    open: Vec<previews::Model>,
    heads: &[Commit],
) -> Result<()> {
    let mut missing = false;
    for row in open {
        match heads.iter().find(|head| head.branch == row.branch) {
            Some(newest) => {
                if commit_of(engine, Some(&row)).await?.as_ref() != Some(&newest.id) {
                    update(engine, found, source, newest, "").await?;
                }
            }
            None if job.tries == 0 => missing = true,
            None => {
                let close = ClosePreview { id: row.id, changed_at: None };
                run(&engine.cx, &Actor::system("previews"), close).await?;
            }
        }
    }
    if missing {
        let job = BranchJob { tries: 1, ..job };
        let tx = engine.cx.db.begin_write().await?;
        let at = engine.cx.clock.now_ms() + MISSING_MS;
        save_job(&tx, &found.service.server_id, &job, at).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// The commit that a preview has now.
async fn commit_of(engine: &Engine, row: Option<&previews::Model>) -> Result<Option<String>> {
    let Some(row) = row else { return Ok(None) };
    let details = all_details(engine.cx.db.read(), [&*row.id]).await?;
    Ok(details.into_values().next().map(|details| details.commit))
}

async fn update(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    newest: &Commit,
    title: &str,
) -> Result<()> {
    let repo = source.repo.as_deref().unwrap_or_default();
    let update =
        UpdatePreview::of_branch(&found.service.id, repo, &newest.branch, &newest.id, title);
    match run(&engine.cx, &Actor::system("git"), update).await {
        // Such as too many. The next push tries again.
        Err(Error::Conflict { message }) => {
            tracing::warn!("no preview of branch {:?}: {message}", newest.branch);
            Ok(())
        }
        done => done.map(drop),
    }
}

/// Looks again later. `false` if that was done often enough.
async fn again(engine: &Engine, found: &Found, mut job: BranchJob) -> Result<bool> {
    let Some(wait) = AGAIN_MS.get(job.tries) else { return Ok(false) };
    job.tries += 1;
    let tx = engine.cx.db.begin_write().await?;
    let at = engine.cx.clock.now_ms() + wait;
    save_job(&tx, &found.service.server_id, &job, at).await?;
    tx.commit().await?;
    Ok(true)
}

async fn look_at_all(engine: &Engine) -> Result<()> {
    let mut apps: Vec<_> =
        open_of_branches(&engine.cx).await?.into_iter().map(|row| row.service_id).collect();
    apps.sort();
    apps.dedup();
    for service_id in apps {
        let Ok(found) = Found::find_active(engine.cx.db.read(), &service_id).await else {
            continue;
        };
        let job = BranchJob { service_id, ..Default::default() };
        let tx = engine.cx.db.begin_write().await?;
        save_job(&tx, &found.service.server_id, &job, engine.cx.clock.now_ms()).await?;
        tx.commit().await?;
    }
    Ok(())
}
