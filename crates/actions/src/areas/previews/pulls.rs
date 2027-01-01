//! What a Git host tells about pull requests.

use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{connections, jobs, previews, services},
    kinds::JobState,
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    ClosePreview, Pull, UpdatePreview, Wanted, actions::OLD_NEWS, all_details, apps_of,
    refused::note,
};
use crate::{Actor, Cx, areas::git::SKIP, run};

/// The name of the job's handler in `engine`, which looks whether a pull request changes what the
/// app watches.
pub const PULL: &str = "previews.pull";

/// [`SKIP`] and one that is only for previews. In the title it counts for the whole pull request, and
/// in the message of a commit for that commit.
pub const SKIP_PREVIEW: [&str; SKIP.len() + 1] = {
    let mut words = ["[skip preview]"; SKIP.len() + 1];
    let mut at = 0;
    while at < SKIP.len() {
        words[at] = SKIP[at];
        at += 1;
    }
    words
};

/// How many pull requests of one app may wait for a look. Strangers can open many of them, and all
/// teams share the queue.
const MOST_WAITING: u64 = 20;

/// A look at a pull request that has no preview yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullJob {
    /// The app that gets the preview.
    pub service_id: String,
    pub provider: String,
    pub pull: Pull,
    /// How often it was looked for already.
    pub tries: usize,
}

impl PullJob {
    fn group(service_id: &str, number: u64) -> String {
        format!("{PULL}:{service_id}:{number}")
    }

    /// Of those for one pull request only the newest waits. `false` if too many wait already.
    pub async fn save(&self, cx: &Cx, server_id: &str, run_at_ms: i64) -> Result<bool> {
        let tx = cx.db.begin_write().await?;
        let group = Self::group(&self.service_id, self.pull.number);
        queue::cancel_waiting(&tx, &group).await?;
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.starts_with(format!("{PULL}:{}:", self.service_id)))
            .filter(jobs::Column::State.eq(JobState::Waiting));
        if waiting.count(&*tx).await? >= MOST_WAITING {
            return Ok(false);
        }
        let mut payload = serde_json::to_value(self).internal()?;
        payload["handler"] = json!(PULL);
        let job = NewJob {
            kind: JobKind::Check,
            payload,
            server_id: server_id.to_owned(),
            group_key: Some(group),
            run_at_ms,
        };
        queue::enqueue(&tx, job).await?;
        tx.commit().await?;
        Ok(true)
    }
}

/// Makes, updates or closes the previews of a pull request, and says how many there are. Wake
/// `engine` afterwards. `actor` is only for the history.
pub async fn received(
    cx: &Cx,
    actor: &Actor,
    connection: &connections::Model,
    pull: &Pull,
) -> Result<usize> {
    let db = cx.db.read();
    if pull.number == 0 {
        return Ok(0);
    }
    let title = pull.title.to_lowercase();
    let skips = SKIP_PREVIEW.iter().any(|word| title.contains(word));
    let mut count = 0;
    for (found, source) in apps_of(cx, connection, Some(&pull.repo)).await? {
        let app = found.service;
        let open = newest(cx, &app.id, pull.number).await?.filter(|row| row.closed_at.is_none());
        if !pull.open {
            forget_look(cx, &app.id, pull.number).await?;
            note(cx, &app.id, pull, None).await?;
            if let Some(row) = open {
                count += usize::from(close(cx, actor, row, pull).await?);
            }
            continue;
        }
        let wanted = Wanted::read(db, &app.id).await?;
        // An app without a branch follows the main one.
        let own = source.branch.or_else(|| pull.main.clone());
        let follows = wanted.any_base || own.is_none_or(|branch| branch == pull.into);
        if !wanted.pulls || (open.is_none() && !follows) {
            continue;
        }
        // Nothing new to build, and nobody waits for a label.
        if pull.relabeled && wanted.label.is_none() {
            continue;
        }
        if !wanted.takes(pull) {
            forget_look(cx, &app.id, pull.number).await?;
            note(cx, &app.id, pull, None).await?;
            let Some(row) = open else { continue };
            let details = all_details(db, [&*row.id]).await?;
            if !details.get(&row.id).is_some_and(|details| details.asked) {
                count += usize::from(close(cx, actor, row, pull).await?);
            }
            continue;
        }
        if pull.relabeled && open.is_some() {
            continue;
        }
        // An open one keeps its version.
        if skips {
            forget_look(cx, &app.id, pull.number).await?;
            note(cx, &app.id, pull, None).await?;
            continue;
        }
        let watches = source.watch_paths.0.as_array().is_some_and(|all| !all.is_empty());
        let made = if open.is_none() && wanted.only_touched && watches {
            look(cx, &app, &connection.provider, pull).await?
        } else {
            make(cx, actor, &app.id, &connection.provider, pull).await?
        };
        count += usize::from(made);
    }
    Ok(count)
}

/// `false` if a newer message about the pull request was here already.
async fn close(cx: &Cx, actor: &Actor, row: previews::Model, pull: &Pull) -> Result<bool> {
    let close = ClosePreview { id: row.id, changed_at: pull.changed_at };
    match run(cx, actor, close).await {
        Ok(_) => Ok(true),
        Err(Error::Conflict { message }) => {
            tracing::warn!("pull request {} stays: {message}", pull.number);
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Lets `engine` compare it with the folders that the app watches.
async fn look(cx: &Cx, app: &services::Model, provider: &str, pull: &Pull) -> Result<bool> {
    let job = PullJob {
        service_id: app.id.clone(),
        provider: provider.to_owned(),
        pull: pull.clone(),
        tries: 0,
    };
    let saved = job.save(cx, &app.server_id, cx.clock.now_ms()).await?;
    if !saved {
        let reason = format!("{MOST_WAITING} pull requests already wait. Push again later.");
        note(cx, &app.id, pull, Some(reason)).await?;
    }
    Ok(saved)
}

async fn forget_look(cx: &Cx, service_id: &str, number: u64) -> Result<()> {
    let group = PullJob::group(service_id, number);
    let waits = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(&group))
        .filter(jobs::Column::State.eq(JobState::Waiting));
    if waits.one(cx.db.read()).await?.is_some() {
        let tx = cx.db.begin_write().await?;
        queue::cancel_waiting(&tx, &group).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Makes the preview of an open pull request or brings it up to date. `false` if it is refused. Then
/// the app's settings say why, and the next push tries again.
pub async fn make(
    cx: &Cx,
    actor: &Actor,
    service_id: &str,
    provider: &str,
    pull: &Pull,
) -> Result<bool> {
    let update = UpdatePreview::new(service_id, provider, pull.clone());
    match run(cx, actor, update).await {
        Ok(_) => {
            note(cx, service_id, pull, None).await?;
            Ok(true)
        }
        // The other apps of the repository still get theirs.
        Err(Error::Conflict { message }) => {
            tracing::warn!("no preview of pull request {}: {message}", pull.number);
            if message != OLD_NEWS {
                note(cx, service_id, pull, Some(message.to_string())).await?;
            }
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

async fn newest(cx: &Cx, service_id: &str, number: u64) -> Result<Option<previews::Model>> {
    let row = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::PullRequest.eq(i64::try_from(number).unwrap_or(i64::MAX)))
        .order_by_desc(previews::Column::Id);
    Ok(row.one(cx.db.read()).await?)
}
