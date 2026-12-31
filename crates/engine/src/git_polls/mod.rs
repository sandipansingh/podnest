//! Looks for new commits of the apps that want it, because their Git host cannot send a message.
//!
//! A look only finds out that something changed. Then it saves the same job as a push does, and that
//! job decides what is deployed. So a look and a webhook together deploy a commit once, and all rules
//! for pushes count.
//!
//! Without such an app, a round is one small question to the database.

mod due;

use std::{collections::BTreeMap, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures_util::{StreamExt, stream};
use podnest_actions::areas::{
    deploy_waits::held,
    git::{PushJob, TAGS, enqueue, fits},
    git_polls::{Looked, Poll, all, last, rule, save_looked, why_not},
    services::{Found, SourceSpec},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, deploys},
    kinds::SourceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, timeout};

use crate::{
    Engine,
    build::{newest, tags},
    deploy::source::{address, reach},
    work::Every,
};
use due::{Question, is_due, round};

inventory::submit! {
    Every {
        name: "git_polls",
        seconds: 60,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

/// Of one question. A push has more time, but here slow hosts would hold up those of others.
const LONGEST: Duration = Duration::from_secs(20);
/// After this, a round asks nothing new. The rest comes first in the next one.
const ROUND: Duration = Duration::from_secs(50);
/// Each host gets its questions one after the other.
const HOSTS_AT_ONCE: usize = 4;

/// A service whose time has come.
struct Due {
    found: Found,
    source: SourceSpec,
}

/// What a host answered.
struct Answer {
    /// The branch, or the highest tag with its whole name.
    branch: String,
    commit: String,
    /// Changes when something was pushed.
    mark: String,
}

async fn look(engine: &Engine) -> Result<()> {
    let polls = all(engine.cx.db.read()).await?;
    if polls.is_empty() {
        return Ok(());
    }
    let (due, questions) = collect(engine, polls).await?;
    let end = Instant::now() + ROUND;
    stream::iter(round(questions))
        .for_each_concurrent(HOSTS_AT_ONCE, async |questions| {
            for question in questions {
                if Instant::now() >= end {
                    return;
                }
                if let Err(error) = ask(engine, &due, &question).await {
                    tracing::error!("could not look for new commits: {error}");
                }
            }
        })
        .await;
    Ok(())
}

/// The services whose time has come, and one question for all that have the same code.
async fn collect(
    engine: &Engine,
    polls: BTreeMap<String, Poll>,
) -> Result<(BTreeMap<String, Due>, Vec<Question>)> {
    let (db, now) = (engine.cx.db.read(), engine.cx.clock.now_ms());
    let (mut due, mut questions) = (BTreeMap::new(), BTreeMap::<String, Question>::new());
    for (id, Poll { every_minutes, looked }) in polls {
        // It may be in the bin.
        let Ok(found) = Found::find_active(db, &id).await else { continue };
        let Some(source) = SourceSpec::find(db, &id).await? else { continue };
        if why_not(&found, Some(&source)).is_some() {
            continue;
        }
        let place = place_of(&found, &source)?;
        // It says nothing about another branch.
        let looked = looked.filter(|looked| looked.place == place);
        let at = looked.map(|looked| (looked.at, looked.fails));
        if !is_due(&place, every_minutes, at, now) {
            continue;
        }
        let at = at.map(|(at, _)| at);
        if let Some(question) = questions.get_mut(&place) {
            question.last = question.last.min(at);
            question.services.push(id.clone());
        } else {
            let host = host_of(engine, &source).await?;
            let team_id = found.place.project.team_id.clone();
            let question = Question { host, team_id, last: at, services: vec![id.clone()] };
            questions.insert(place, question);
        }
        due.insert(id, Due { found, source });
    }
    Ok((due, questions.into_values().collect()))
}

/// The code that a service follows. It holds the team, because not every team may reach the same
/// addresses, and none may learn what another one can reach.
fn place_of(found: &Found, source: &SourceSpec) -> Result<String> {
    let SourceSpec { connection_id, repo, branch, tag_pattern, .. } = source;
    let team = &found.place.project.team_id;
    serde_json::to_string(&(team, source.kind, connection_id, repo, branch, tag_pattern)).internal()
}

/// A name for the host, so that it does not get too many questions at once.
async fn host_of(engine: &Engine, source: &SourceSpec) -> Result<String> {
    if let Some(id) = &source.connection_id {
        let row = connections::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
        return Ok(row.map_or_else(String::new, |row| row.provider));
    }
    if source.kind == SourceKind::Github {
        return Ok("github".into());
    }
    let repo = source.repo.as_deref().unwrap_or_default();
    let host = match url::Url::parse(repo) {
        Ok(url) => url.host_str().unwrap_or_default().to_lowercase(),
        // user@host:path
        Err(_) => {
            let name = repo.split(':').next().unwrap_or_default();
            name.rsplit('@').next().unwrap_or_default().to_lowercase()
        }
    };
    Ok(match &*host {
        "github.com" => "github".into(),
        "gitlab.com" => "gitlab".into(),
        "bitbucket.org" => "bitbucket".into(),
        _ => host,
    })
}

/// Asks the host once, and saves what it means for each of the services.
async fn ask(engine: &Engine, due: &BTreeMap<String, Due>, question: &Question) -> Result<()> {
    let services: Vec<&Due> = question.services.iter().filter_map(|id| due.get(id)).collect();
    let Some(Due { found, source }) = services.first() else { return Ok(()) };
    let late = |_| Err(Error::conflict("The Git server did not answer within 20 seconds."));
    let answer = timeout(LONGEST, answer_of(engine, found, source)).await.unwrap_or_else(late);
    if let Err(error @ Error::Internal(_)) = &answer {
        tracing::warn!("could not ask a Git host for new commits: {error}");
    }
    let place = place_of(found, source)?;
    for Due { found, .. } in services {
        let tx = engine.cx.db.begin_write().await?;
        take(engine, &tx, found, &place, &answer).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn answer_of(engine: &Engine, found: &Found, source: &SourceSpec) -> Result<Answer> {
    let (url, reach) = (address(engine, found, source).await?, reach(engine, found).await?);
    let Some(pattern) = &source.tag_pattern else {
        let newest = newest(&url, source.branch.as_deref(), reach).await?;
        // The name of the main branch too, so that this job and that of a push wait for each other.
        return Ok(Answer { branch: newest.branch, mark: newest.id.clone(), commit: newest.id });
    };
    let mut fitting = tags(&url, reach).await?;
    fitting.retain(|tag| fits(pattern, &tag.branch));
    let mut hash = Sha256::new();
    for tag in &fitting {
        hash.update(format!("{} {}\n", tag.branch, tag.id));
    }
    let mark = BASE64_STANDARD.encode(hash.finalize());
    // Without any, there is nothing to deploy.
    let highest = fitting.into_iter().next().unwrap_or_default();
    Ok(Answer { branch: format!("{TAGS}{}", highest.branch), commit: highest.id, mark })
}

/// Saves what was seen, and in the same step the job for what is new.
async fn take(
    engine: &Engine,
    tx: &WriteTx,
    found: &Found,
    place: &str,
    answer: &Result<Answer>,
) -> Result<()> {
    let id = &found.service.id;
    // Somebody may have switched it off, deleted the app or chosen another branch meanwhile.
    if rule(&**tx, id).await?.is_none() {
        return Ok(());
    }
    let Ok(found) = Found::find_active(&**tx, id).await else { return Ok(()) };
    let source = SourceSpec::find(&**tx, id).await?;
    if source.is_none_or(|source| place_of(&found, &source).ok().as_deref() != Some(place)) {
        return Ok(());
    }
    let before = last(&**tx, id).await?.filter(|looked| looked.place == place);
    let now = engine.cx.clock.now_ms();
    let looked = match answer {
        Ok(answer) => {
            let seen = before.as_ref().and_then(|looked| looked.seen.as_deref());
            if !answer.commit.is_empty()
                && seen != Some(&answer.mark)
                && is_news(tx, id, seen.is_none(), &answer.commit).await?
            {
                let push = PushJob {
                    service_id: id.clone(),
                    branch: Some(answer.branch.clone()).filter(|branch| !branch.is_empty()),
                    commit: Some(answer.commit.clone()),
                    ..Default::default()
                };
                enqueue(tx, &found.service.server_id, &push, now).await?;
            }
            let (place, seen) = (place.to_owned(), Some(answer.mark.clone()));
            Looked { at: now, place, seen, fails: 0, problem: None }
        }
        Err(error) => Looked {
            at: now,
            place: place.to_owned(),
            fails: before.as_ref().map_or(0, |looked| looked.fails).saturating_add(1),
            seen: before.and_then(|looked| looked.seen),
            problem: Some(error.public_message()),
        },
    };
    save_looked(tx, id, &looked).await
}

/// Whether the job of a push should look at this commit. It decides the rest.
async fn is_news(tx: &WriteTx, service_id: &str, is_first: bool, commit: &str) -> Result<bool> {
    // It waits for its tests already.
    if held(&**tx, service_id).await?.is_some_and(|held| held.commit == commit) {
        return Ok(false);
    }
    let of_service = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::CommitSha.is_not_null());
    if is_first {
        // Nothing says that it was pushed just now. So it does not start with an app by itself, and
        // changes nothing about an older version that a person chose.
        let known = of_service.clone().filter(deploys::Column::CommitSha.eq(commit));
        return Ok(of_service.one(&**tx).await?.is_some() && known.one(&**tx).await?.is_none());
    }
    let newest = of_service.order_by_desc(deploys::Column::Number).one(&**tx).await?;
    Ok(newest.is_none_or(|deploy| deploy.commit_sha.as_deref() != Some(commit)))
}
