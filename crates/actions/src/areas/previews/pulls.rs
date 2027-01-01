//! What a Git host tells about pull requests.

use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, jobs, previews, services},
    kinds::JobState,
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter, QueryOrder,
    },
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
    /// One look of an app runs at a time, because a slow Git host would hold up the jobs of everybody.
    fn group(service_id: &str) -> String {
        format!("{PULL}:{service_id}")
    }

    /// Of those for one pull request only the newest counts, also if an older one runs already.
    /// `false` if too many wait already. Then the app's settings say so.
    async fn save(&self, cx: &Cx, server_id: &str) -> Result<bool> {
        let tx = cx.db.begin_write().await?;
        stop_looks(&tx, &self.service_id, self.pull.number).await?;
        let saved = self.add(&tx, server_id, cx.clock.now_ms()).await?;
        tx.commit().await?;
        self.note_if_full(cx, saved).await?;
        Ok(saved)
    }

    /// Looks again later, for the job `job_id` that could not. Not if something newer about the pull
    /// request arrived meanwhile. Only `engine` calls it.
    pub async fn again(mut self, cx: &Cx, job_id: &str, run_at_ms: i64) -> Result<()> {
        self.tries += 1;
        let tx = cx.db.begin_write().await?;
        let job = running(&tx, job_id).await?;
        let Some(job) = job else { return Ok(()) };
        let saved = self.add(&tx, &job.server_id, run_at_ms).await?;
        tx.commit().await?;
        self.note_if_full(cx, saved).await
    }

    async fn add(&self, tx: &WriteTx, server_id: &str, run_at_ms: i64) -> Result<bool> {
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(Self::group(&self.service_id)))
            .filter(jobs::Column::State.eq(JobState::Waiting));
        if waiting.count(&**tx).await? >= MOST_WAITING {
            return Ok(false);
        }
        let mut payload = serde_json::to_value(self).internal()?;
        payload["handler"] = json!(PULL);
        let job = NewJob {
            kind: JobKind::Check,
            payload,
            server_id: server_id.to_owned(),
            group_key: Some(Self::group(&self.service_id)),
            run_at_ms,
        };
        queue::enqueue(tx, job).await?;
        Ok(true)
    }

    async fn note_if_full(&self, cx: &Cx, saved: bool) -> Result<()> {
        if saved {
            return Ok(());
        }
        let reason = format!("{MOST_WAITING} pull requests already wait. Push again later.");
        note(cx, &self.service_id, &self.pull, Some(reason)).await
    }

    /// Makes the preview after the look of the job `job_id`. Not if something newer about the pull
    /// request arrived meanwhile, such as that it was closed. Only `engine` calls it.
    pub async fn make(&self, cx: &Cx, actor: &Actor, job_id: &str) -> Result<bool> {
        let update = UpdatePreview::new(&self.service_id, &self.provider, self.pull.clone());
        made(cx, actor, &self.service_id, &self.pull, update.after_look(job_id)).await
    }
}

/// In the payload of a look that runs while something newer about its pull request arrived. It stays
/// a running job until it ends, so that the next one of the app waits for it.
const OLD: &str = "old";

/// The look, if nothing newer about its pull request arrived since it began.
pub(super) async fn running(tx: &WriteTx, job_id: &str) -> Result<Option<jobs::Model>> {
    let job = jobs::Entity::find_by_id(job_id).filter(jobs::Column::State.eq(JobState::Running));
    Ok(job.one(&**tx).await?.filter(|job| job.payload.0[OLD] != true))
}

/// The looks at one pull request that did not end yet.
async fn looks_at(
    db: &impl ConnectionTrait,
    service_id: &str,
    number: u64,
) -> Result<Vec<jobs::Model>> {
    let looks = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(PullJob::group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    let mut looks = looks.all(db).await?;
    looks.retain(|job| job.payload.0["pull"]["number"] == number);
    Ok(looks)
}

async fn stop_looks(tx: &WriteTx, service_id: &str, number: u64) -> Result<()> {
    for look in looks_at(&**tx, service_id, number).await? {
        let waits = look.state == JobState::Waiting;
        let mut payload = look.payload.clone();
        let mut look = look.into_active_model();
        if waits {
            look.state = Set(JobState::Canceled);
        } else {
            payload.0[OLD] = json!(true);
            look.payload = Set(payload);
        }
        look.update(&**tx).await?;
    }
    Ok(())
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
        if !pull.open {
            // First, or a look could still make one after `open` was read.
            forget_look(cx, &app.id, pull.number).await?;
        }
        let open = newest(cx, &app.id, pull.number).await?.filter(|row| row.closed_at.is_none());
        if !pull.open {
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
        // What a person asked for follows its pull request, whatever the app wants.
        let asked = match &open {
            Some(row) => {
                let details = all_details(db, [&*row.id]).await?;
                details.get(&row.id).is_some_and(|details| details.asked)
            }
            None => false,
        };
        if !asked && (!wanted.pulls || (open.is_none() && !follows)) {
            continue;
        }
        // Nothing new to build, and nobody waits for a label.
        if pull.relabeled && wanted.label.is_none() {
            continue;
        }
        if !asked && !wanted.takes(pull) {
            forget_look(cx, &app.id, pull.number).await?;
            note(cx, &app.id, pull, None).await?;
            let Some(row) = open else { continue };
            count += usize::from(close(cx, actor, row, pull).await?);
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
    job.save(cx, &app.server_id).await
}

async fn forget_look(cx: &Cx, service_id: &str, number: u64) -> Result<()> {
    if !looks_at(cx.db.read(), service_id, number).await?.is_empty() {
        let tx = cx.db.begin_write().await?;
        stop_looks(&tx, service_id, number).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Makes the preview of an open pull request or brings it up to date. `false` if it is refused. Then
/// the app's settings say why, and the next push tries again.
async fn make(
    cx: &Cx,
    actor: &Actor,
    service_id: &str,
    provider: &str,
    pull: &Pull,
) -> Result<bool> {
    let update = UpdatePreview::new(service_id, provider, pull.clone());
    made(cx, actor, service_id, pull, update).await
}

async fn made(
    cx: &Cx,
    actor: &Actor,
    service_id: &str,
    pull: &Pull,
    update: UpdatePreview,
) -> Result<bool> {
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
