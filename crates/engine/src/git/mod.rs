//! Deploys what was pushed.
//!
//! A message from a Git host only says that it is time to look. What gets deployed is what the host
//! itself names as the newest commit of the service's branch, or as its highest tag. So a message that arrives twice, late
//! or in the wrong order does no harm, and a commit that the service does not follow is never deployed.

mod report;
mod shown;
mod waits;
mod webhooks;

use podnest_actions::{
    Actor,
    areas::{
        connections::{find_in_team, open, read_settings},
        deploys::CreateDeploy,
        git::{HANDLER, PushJob, SKIP, TAGS, enqueue},
        git_polls,
        previews::SKIP_PREVIEW,
        services::{Found, SourceSpec, is_by_hand},
    },
    run,
};
use podnest_core::{OrInternal, Result};
use podnest_db::{
    entities::{connections, deploys, sources},
    kinds::{DeployTrigger, EnvironmentKind},
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::{git::GitHost, network::Reach};

use crate::{
    Engine,
    build::{Commit, Repository, differ, history as commits_until, newest, says},
    deploy::source::{address, fitting_tags, followed, no_tag, reach},
    work::{Every, Handler},
};

pub use report::tell;
pub(crate) use shown::show_soon;

/// The waits before looking again, if the host does not show the pushed commit yet or does not
/// answer.
pub(crate) const AGAIN_MS: [i64; 4] = [3_000, 10_000, 60_000, 300_000];

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { pushed(&engine, job).await }),
    }
}

// Hosts do not send a message again that did not arrive, so this also runs on every start.
inventory::submit! {
    Every {
        name: "git.missed",
        seconds: 6 * 60 * 60,
        run: |engine| Box::pin(async move { look_for_missed(&engine).await }),
    }
}

/// Opens a team's connection to a Git host.
pub async fn host(engine: &Engine, team_id: &str, connection_id: &str) -> Result<Box<dyn GitHost>> {
    let row = find_in_team(engine.cx.db.read(), team_id, connection_id).await?;
    open::<dyn GitHost>(&engine.cx, &row).await
}

async fn pushed(engine: &Engine, job: Job) -> Result<()> {
    let push: PushJob = serde_json::from_value(job.payload).internal()?;
    let db = engine.cx.db.read();
    // It may be gone or changed since the push.
    let Ok(found) = Found::find_active(db, &push.service_id).await else { return Ok(()) };
    // Also if somebody chose that only after the push.
    if is_by_hand(&found.service) {
        return waits::forget(engine, &push.service_id).await;
    }
    let Some(source) = SourceSpec::find(db, &push.service_id).await? else { return Ok(()) };
    let tag = push.branch.as_ref().and_then(|branch| branch.strip_prefix(TAGS));
    if source.tag_pattern.is_some() {
        if push.commit.is_some() && tag.is_none() {
            return Ok(());
        }
    } else if tag.is_some()
        || source.branch.as_ref().zip(push.branch.as_ref()).is_some_and(|(own, new)| own != new)
    {
        return Ok(());
    }
    let history = History::read(engine, &push.service_id).await?;
    let look = async {
        let (url, reach) = (address(engine, &found, &source).await?, reach(engine, &found).await?);
        // `known` is whether the host shows already what was pushed.
        let (newest, known) = if let Some(pattern) = &source.tag_pattern {
            let tags = fitting_tags(&url, &source, pattern, reach).await?;
            let known = tag.is_none_or(|tag| tags.iter().any(|one| one.branch == tag));
            (tags.into_iter().next().ok_or_else(|| no_tag(&source, pattern))?, known)
        } else {
            let newest = newest(&url, source.branch.as_deref(), reach).await?;
            // Without a branch of its own, the service follows the repository's main branch.
            if push.branch.as_ref().is_some_and(|branch| *branch != newest.branch) {
                return Ok((None, true));
            }
            let known = push.commit.as_ref();
            let known = known.is_none_or(|commit| *commit == newest.id || history.has(commit));
            (newest, known)
        };
        let is_new = if !history.has(&newest.id) {
            // Without a push that Podnest knows of, it does not start with a service by itself.
            push.commit.is_some() || history.any()
        } else {
            match history.last() {
                // It came back, such as after a forced push. If a person deployed an older commit
                // that the service still follows, they chose it, and a repeated message changes
                // nothing about that.
                Some((last, trigger)) if push.commit.is_some() && *last != newest.id => {
                    *trigger == DeployTrigger::Push
                        || followed(&url, &source, last, reach).await?.is_none()
                }
                _ => false,
            }
        };
        if !is_new {
            waits::forget_older(engine, &push.service_id, &newest.id).await?;
            return Ok((None, known));
        }
        // All of this was looked at before.
        if waits::is_held(engine, &push.service_id, &newest.id).await? {
            return Ok((Some(newest), known));
        }
        let about = (newest, &push, &history);
        Ok((to_deploy(engine, &found, &source, &url, about, reach).await?, known))
    };
    match look.await {
        Ok((Some(commit), _)) => deploy(engine, &found, &source, &push, &commit).await,
        // Large hosts take a moment until every one of their machines knows a new commit.
        Ok((None, false)) => again(engine, &found, push).await.map(drop),
        Ok((None, true)) => Ok(()),
        Err(error) => {
            let Some(commit) = push.commit.clone() else { return Err(error) };
            if again(engine, &found, push.clone()).await? {
                return Ok(());
            }
            if history.has(&commit) {
                return Ok(());
            }
            // A deploy that fails is where people look for the reason.
            let commit = Commit { id: commit, ..Default::default() };
            deploy(engine, &found, &source, &push, &commit).await
        }
    }
}

/// The commit to deploy, if any. That is the newest one, unless it says otherwise or nothing changed
/// since the live version in the places that the service watches. A tag is a choice of its own, and
/// the first version always deploys, so there neither matters. Only a preview can begin with a commit
/// that is not to be deployed.
async fn to_deploy(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    url: &Repository,
    (newest, push, history): (Commit, &PushJob, &History),
    reach: Reach,
) -> Result<Option<Commit>> {
    let live = found.service.live_deploy_id.as_ref();
    let of_preview = found.place.environment.kind == EnvironmentKind::Preview;
    if source.tag_pattern.is_some() || (live.is_none() && !of_preview) {
        return Ok(Some(newest));
    }
    let live = match live {
        Some(live) => deploys::Entity::find_by_id(live).one(engine.cx.db.read()).await?,
        None => None,
    };
    let old = live.and_then(|live| live.commit_sha);
    let words = if of_preview { &SKIP_PREVIEW[..] } else { &SKIP[..] };
    // Read from the host, because what came with the push may be old or only the first line. If it
    // cannot be read, it is better to deploy.
    let skips = async |commit: &str| says(url, commit, words, reach).await.unwrap_or(false);
    let commit = if !skips(&newest.id).await {
        newest
    } else {
        // A commit that is not to be deployed may have been pushed just after one that is.
        let Some(old) = &old else { return Ok(None) };
        let mut found = None;
        let mut others: Vec<&String> = push.commit.iter().chain(&push.earlier).collect();
        others.retain(|id| **id != newest.id && !history.has(id));
        if others.is_empty() {
            return Ok(None);
        }
        let on_branch = commits_until(url, &newest.id, reach).await?;
        for id in others {
            if on_branch.contains(id)
                && !skips(id).await
                // The message of an old push can come again, and must not bring back what was before.
                && commits_until(url, id, reach).await?.contains(old)
            {
                found = Some(Commit { id: id.clone(), ..newest });
                break;
            }
        }
        let Some(found) = found else { return Ok(None) };
        found
    };
    let (Some(old), false) = (old, source.watch_paths.is_empty()) else { return Ok(Some(commit)) };
    // The old commit may be gone, such as after a forced push. Then it is better to deploy.
    let differs = differ(url, &old, &commit.id, &source.watch_paths, reach).await.unwrap_or(true);
    Ok(differs.then_some(commit))
}

/// Looks again later. `false` if that was done often enough.
async fn again(engine: &Engine, found: &Found, mut push: PushJob) -> Result<bool> {
    let Some(wait) = AGAIN_MS.get(push.tries) else { return Ok(false) };
    push.tries += 1;
    let tx = engine.cx.db.begin_write().await?;
    enqueue(&tx, &found.service.server_id, &push, engine.cx.clock.now_ms() + wait).await?;
    tx.commit().await?;
    Ok(true)
}

/// Deploys a commit, unless the app waits for its tests and they did not pass yet.
async fn deploy(
    engine: &Engine,
    found: &Found,
    source: &SourceSpec,
    push: &PushJob,
    commit: &Commit,
) -> Result<()> {
    if !waits::may_deploy(engine, found, source, push, commit).await? {
        return Ok(());
    }
    let mut action = CreateDeploy::new(&push.service_id, Some(commit.id.clone()));
    action.trigger = DeployTrigger::Push;
    if push.commit.as_ref() == Some(&commit.id) {
        action.commit_message = push.message.clone();
    }
    run(&engine.cx, &Actor::system("git"), action).await.map(drop)
}

/// The commits of a service's deploys, newest first.
struct History(Vec<(String, DeployTrigger)>);

impl History {
    async fn read(engine: &Engine, service_id: &str) -> Result<Self> {
        let rows = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(service_id))
            .order_by_desc(deploys::Column::Number)
            .all(engine.cx.db.read())
            .await?;
        let commit = |row: deploys::Model| Some((row.commit_sha?, row.trigger));
        Ok(Self(rows.into_iter().filter_map(commit).collect()))
    }

    fn any(&self) -> bool {
        !self.0.is_empty()
    }

    fn has(&self, commit: &str) -> bool {
        self.0.iter().any(|(one, _)| one == commit)
    }

    fn last(&self) -> Option<&(String, DeployTrigger)> {
        self.0.first()
    }
}

/// Looks for pushes whose message never arrived, such as while the server was off.
async fn look_for_missed(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    for connection in connections::Entity::find().all(db).await? {
        // Whoever has set no hook secret did not ask for deploys on a push.
        let hooks = read_settings(&engine.cx.secrets, &connection).is_ok_and(|settings| {
            settings.get("hook_secret").is_some_and(|s| !s.expose().is_empty())
        });
        if !hooks {
            continue;
        }
        let used = sources::Entity::find().filter(sources::Column::ConnectionId.eq(&connection.id));
        for source in used.all(db).await? {
            // The code of a fork is only deployed after a person allowed it.
            if source.branch.as_ref().is_some_and(|branch| branch.starts_with("refs/")) {
                continue;
            }
            // It looks more often by itself, and two looks at once could deploy a commit twice.
            if git_polls::rule(db, &source.service_id).await?.is_some() {
                continue;
            }
            let Ok(found) = Found::find_active(db, &source.service_id).await else { continue };
            if is_by_hand(&found.service) {
                continue;
            }
            let push = PushJob {
                service_id: source.service_id,
                branch: source.branch,
                ..Default::default()
            };
            let tx = engine.cx.db.begin_write().await?;
            enqueue(&tx, &found.service.server_id, &push, engine.cx.clock.now_ms()).await?;
            tx.commit().await?;
        }
    }
    Ok(())
}
