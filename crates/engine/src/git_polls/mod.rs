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
use futures_util::{StreamExt, stream::FuturesUnordered};
use podnest_actions::areas::{
    connections::{find_in_team, read_settings},
    deploy_waits::held,
    git::{PushJob, TAGS, enqueue, fits},
    git_polls::{Follower, Looked, Poll, all, last, rule, save_looked},
    services::{Found, SourceSpec},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::deploys,
    kinds::SourceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, timeout};

use crate::{
    Engine,
    build::{newest, tags},
    deploy::source::{address, reach},
    work::Every,
};
use due::{Question, host_in, is_due, next, round};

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
/// Questions, each to another host.
const AT_ONCE: usize = 4;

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
    let mut waiting = round(collect(engine, polls).await?);
    let end = Instant::now() + ROUND;
    let (mut asking, mut answers) = (Vec::<Question>::new(), FuturesUnordered::new());
    loop {
        while asking.len() < AT_ONCE
            && Instant::now() < end
            && let Some(number) = next(&waiting, &asking)
        {
            let question = waiting.remove(number);
            asking.push(question.clone());
            answers.push(async move {
                let asked = ask(engine, &question).await;
                (question.host, asked)
            });
        }
        let Some((host, asked)) = answers.next().await else { return Ok(()) };
        asking.retain(|question| question.host != host);
        if let Err(error) = asked {
            tracing::error!("could not look for new commits: {error}");
        }
    }
}

/// One question for all services that have the same code and whose time has come.
async fn collect(engine: &Engine, polls: BTreeMap<String, Poll>) -> Result<Vec<Question>> {
    let (db, now) = (engine.cx.db.read(), engine.cx.clock.now_ms());
    let mut questions = BTreeMap::<String, Question>::new();
    for (id, Poll { every_minutes, looked }) in polls {
        let Some(follower) = Follower::find(db, &id).await? else { continue };
        let place = place_of(&follower)?;
        // It says nothing about another branch.
        let looked = looked.filter(|looked| looked.place == place);
        let at = looked.map(|looked| (looked.at, looked.fails));
        if !is_due(&place, every_minutes, at, now) {
            continue;
        }
        let at = at.map(|(at, _)| at);
        if let Some(question) = questions.get_mut(&place) {
            question.last = question.last.min(at);
            question.services.push(id);
        } else {
            let host = host_of(engine, &follower).await?;
            let Follower { team_id, .. } = follower;
            let question =
                Question { host, team_id, place: place.clone(), last: at, services: vec![id] };
            questions.insert(place, question);
        }
    }
    Ok(questions.into_values().collect())
}

/// The code that a service follows. It holds the team, because not every team may reach the same
/// addresses, and none may learn what another one can reach.
fn place_of(follower: &Follower) -> Result<String> {
    let Follower { team_id, source, deploy_key, .. } = follower;
    let SourceSpec { connection_id, repo, branch, tag_pattern, .. } = source;
    let place = (team_id, source.kind, connection_id, repo, branch, tag_pattern);
    let place = serde_json::to_string(&place).internal()?;
    Ok(match deploy_key {
        Some(key) => format!("{place} {key}"),
        None => place,
    })
}

/// A name for the host, so that it does not get too many questions at once.
async fn host_of(engine: &Engine, Follower { team_id, source, .. }: &Follower) -> Result<String> {
    let Some(id) = &source.connection_id else {
        if source.kind == SourceKind::Github {
            return Ok("github".into());
        }
        return Ok(host_in(source.repo.as_deref().unwrap_or_default()));
    };
    // Without it, the question ends before it reaches a host.
    let Ok(row) = find_in_team(engine.cx.db.read(), team_id, id).await else {
        return Ok(id.clone());
    };
    // Every team can have a GitLab of its own, and a slow one must not hold up the others.
    let settings = read_settings(&engine.cx.secrets, &row).unwrap_or_default();
    Ok(settings.get("url").map_or(row.provider, |url| host_in(url.expose())))
}

/// Asks the host once, and saves what it means for each of the services.
async fn ask(engine: &Engine, question: &Question) -> Result<()> {
    let db = engine.cx.db.read();
    let mut first = None;
    for id in &question.services {
        // It may have changed since the round began.
        if let Some(follower) = Follower::find(db, id).await?
            && place_of(&follower)? == question.place
        {
            first = Some((Found::find(db, id).await?, follower.source));
            break;
        }
    }
    let Some((found, source)) = first else { return Ok(()) };
    let late = |_| Err(Error::conflict("The Git server did not answer within 20 seconds."));
    let answer = timeout(LONGEST, answer_of(engine, &found, &source)).await.unwrap_or_else(late);
    if let Err(error @ Error::Internal(_)) = &answer {
        tracing::warn!("could not ask a Git host for new commits: {error}");
    }
    for id in &question.services {
        let tx = engine.cx.db.begin_write().await?;
        take(engine, &tx, id, &question.place, &answer).await?;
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
    id: &str,
    place: &str,
    answer: &Result<Answer>,
) -> Result<()> {
    // Somebody may have switched it off, deleted the app or chosen another branch meanwhile.
    if rule(&**tx, id).await?.is_none() {
        return Ok(());
    }
    let Some(follower) = Follower::find(&**tx, id).await? else { return Ok(()) };
    if place_of(&follower)? != place {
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
                    service_id: id.to_owned(),
                    branch: Some(answer.branch.clone()).filter(|branch| !branch.is_empty()),
                    commit: Some(answer.commit.clone()),
                    ..Default::default()
                };
                enqueue(tx, &follower.server_id, &push, now).await?;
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
    // Only the commits: a deploy also holds all env vars and files that its version had.
    let commits = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::CommitSha.is_not_null())
        .select_only()
        .column(deploys::Column::CommitSha);
    if is_first {
        // Nothing says that it was pushed just now. So it does not start with an app by itself, and
        // changes nothing about an older version that a person chose.
        let known = commits.clone().filter(deploys::Column::CommitSha.eq(commit));
        let any = commits.into_tuple::<String>().one(&**tx).await?;
        return Ok(any.is_some() && known.into_tuple::<String>().one(&**tx).await?.is_none());
    }
    let newest = commits.order_by_desc(deploys::Column::Number).into_tuple::<String>();
    Ok(newest.one(&**tx).await?.as_deref() != Some(commit))
}
