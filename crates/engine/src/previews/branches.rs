//! Previews of branches without a pull request. What the host itself lists counts, never a message.

use podnest_actions::{
    Actor,
    areas::{
        previews::{
            BRANCHES, BranchJob, BranchPush, ClosePreview, SKIP_PREVIEW, UpdatePreview, Wanted,
            all_details, note_branch, open_of_branches, save_job,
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
    build::{Commit, Heads, heads, says},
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
    let mut job: BranchJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    // It may be gone or changed since the push.
    let Ok(found) = Found::find_active(db, &job.service_id).await else { return Ok(()) };
    // A person can also ask for one while they are off, and it follows its branch.
    if !Wanted::read(db, &job.service_id).await?.branches.on
        && !job.pushes.iter().any(|push| push.asked)
        && !open_of_branches(&engine.cx).await?.iter().any(|row| row.service_id == job.service_id)
    {
        return Ok(());
    }
    let Some(source) = SourceSpec::find(db, &job.service_id).await? else { return Ok(()) };
    let list = async {
        heads(&address(engine, &found, &source).await?, reach(engine, &found).await?).await
    };
    let now = engine.cx.clock.now_ms();
    let done = match list.await {
        Ok(heads) => compare(engine, &found, &source, &mut job, &heads, now).await,
        Err(error) => {
            let mut given_up = Vec::new();
            job.pushes.retain_mut(|push| {
                let waits = wait(push, now);
                if !waits && push.asked {
                    given_up.push(push.branch.clone());
                }
                waits
            });
            for branch in given_up {
                tell(engine, &found, &branch, Some(error.public_message().to_string())).await?;
            }
            // An unreachable host says nothing about what is gone.
            if job.pushes.is_empty() {
                return Err(error);
            }
            Ok(())
        }
    };
    let due = job.pushes.iter().map(|push| push.at);
    let missing = job.missing.values().map(|since| since + MISSING_MS);
    if let Some(at) = due.chain(missing).min() {
        let tx = engine.cx.db.begin_write().await?;
        save_job(&tx, &found.service.server_id, job, at).await?;
        tx.commit().await?;
    }
    done
}

/// Brings all previews of the app's branches in line with what the host lists. Leaves in the job what
/// has to be looked for again. One that fails does not stop the others.
async fn compare(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    job: &mut BranchJob,
    heads: &Heads,
    now: i64,
) -> Result<()> {
    // With a pattern for tags, the app itself follows no branch.
    let follows = source.tag_pattern.is_none();
    let own = source.branch.as_ref().or(heads.main.as_ref()).filter(|_| follows);
    // Without knowing which branch is the app's own, none gets a new preview.
    let unclear = follows && own.is_none();
    let newest = |branch: &str| heads.branches.iter().find(|head| head.branch == branch);
    let mut open = open_of_branches(&engine.cx).await?;
    open.retain(|row| row.service_id == found.service.id);
    let mut done = Ok(());

    let before = std::mem::take(&mut job.missing);
    for row in &open {
        let one = if own == Some(&row.branch) {
            close(engine, row).await
        } else if let Some(newest) = newest(&row.branch) {
            let pushed = job.pushes.iter().any(|push| push.branch == row.branch);
            if pushed {
                continue;
            }
            match commit_of(engine, Some(row)).await {
                Ok(old) if old.as_ref() == Some(&newest.id) => continue,
                Ok(_) => update(engine, found, source, newest, "").await,
                Err(error) => Err(error),
            }
        } else if !heads.whole || heads.branches.is_empty() {
            // A list like this proves nothing.
            continue;
        } else {
            let since = *before.get(&row.branch).unwrap_or(&now);
            if now - since < MISSING_MS {
                job.missing.insert(row.branch.clone(), since);
                continue;
            }
            close(engine, row).await
        };
        done = done.and(one);
    }

    let mut later = Vec::new();
    for mut push in std::mem::take(&mut job.pushes) {
        let is_own = own == Some(&push.branch);
        if push.asked {
            let one = ask(engine, found, source, newest(&push.branch), is_own, &push.branch).await;
            done = done.and(one);
            continue;
        }
        if unclear || is_own {
            continue;
        }
        let newest = newest(&push.branch);
        let known = newest.is_some_and(|newest| newest.id == push.commit);
        if let Some(newest) = newest {
            let old = open.iter().find(|row| row.branch == push.branch);
            let title = push.message.as_deref().filter(|_| known).unwrap_or_default();
            let one = match commit_of(engine, old).await {
                Ok(old) if !known && old.as_ref() == Some(&newest.id) => Ok(()),
                // An open one asks this itself, and keeps its version.
                Ok(None) if skips(engine, found, source, &newest.id).await => Ok(()),
                Ok(_) => update(engine, found, source, newest, title).await,
                Err(error) => Err(error),
            };
            done = done.and(one);
        }
        if !known && wait(&mut push, now) {
            later.push(push);
        }
    }
    job.pushes = later;
    done
}

/// Makes the preview that a person asked for, or says why there is none.
async fn ask(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    newest: Option<&Commit>,
    is_own: bool,
    branch: &str,
) -> Result<()> {
    let reason = match newest {
        None => Some("The repository has no such branch.".to_owned()),
        Some(_) if is_own => Some("This is the branch of the app itself.".to_owned()),
        Some(newest) if skips(engine, found, source, &newest.id).await => Some(
            "The message of its newest commit says that it is not to be deployed, such as with \
             [skip ci]."
                .to_owned(),
        ),
        Some(newest) => make(engine, found, source, newest, "", true).await?,
    };
    tell(engine, found, branch, reason).await
}

/// Only for a branch that a person asked for.
async fn tell(engine: &Engine, found: &Found, branch: &str, reason: Option<String>) -> Result<()> {
    note_branch(&engine.cx, &found.service.id, branch, reason).await
}

/// Whether a commit says that it is not to be deployed. If that cannot be read, it is better to do it.
async fn skips(engine: &Engine, found: &Found, source: &SourceSpec, commit: &str) -> bool {
    let ask = async {
        let (url, reach) = (address(engine, found, source).await?, reach(engine, found).await?);
        says(&url, commit, &SKIP_PREVIEW, reach).await
    };
    ask.await.unwrap_or(false)
}

/// Says when to look for a push again. `false` if that was done often enough.
fn wait(push: &mut BranchPush, now: i64) -> bool {
    // Another push brought the job forward.
    if push.at > now {
        return true;
    }
    let Some(wait) = AGAIN_MS.get(push.tries) else { return false };
    push.tries += 1;
    push.at = now + wait;
    true
}

async fn close(engine: &Engine, row: &previews::Model) -> Result<()> {
    let close = ClosePreview { id: row.id.clone(), changed_at: None };
    match run(&engine.cx, &Actor::system("previews"), close).await {
        // A person may have closed it at this moment.
        Err(Error::Conflict { .. } | Error::NotFound { .. }) => Ok(()),
        done => done.map(drop),
    }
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
    // The next push tries again.
    if let Some(reason) = make(engine, found, source, newest, title, false).await? {
        tracing::warn!("no preview of branch {:?}: {reason}", newest.branch);
    }
    Ok(())
}

/// Gives the reason if it is refused, such as that there are too many.
async fn make(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    newest: &Commit,
    title: &str,
    asked: bool,
) -> Result<Option<String>> {
    let repo = source.repo.as_deref().unwrap_or_default();
    let update =
        UpdatePreview::of_branch(&found.service.id, repo, &newest.branch, &newest.id, title);
    match run(&engine.cx, &Actor::system("git"), update.asked(asked)).await {
        Err(Error::Conflict { message }) => Ok(Some(message.to_string())),
        done => done.map(|_| None),
    }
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
        save_job(&tx, &found.service.server_id, job, engine.cx.clock.now_ms()).await?;
        tx.commit().await?;
    }
    Ok(())
}
