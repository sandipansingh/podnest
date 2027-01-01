//! Pushes to branches without a pull request. A message only says that it is time to look: `engine`
//! asks the host which branches there are, and makes, updates or closes the previews.

use std::collections::BTreeMap;

use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, jobs, previews},
    kinds::JobState,
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{OF_BRANCH, Wanted, apps_of};
use crate::{
    Cx,
    areas::git::{Pushed, SEVERAL_BRANCHES, TAGS, first_line},
};

/// The name of the job's handler in `engine`.
pub const BRANCHES: &str = "previews.branches";

/// How many pushed branches of an app may wait for a look. Without a limit, made-up names could fill
/// the queue that all teams share.
const MOST_WAITING: usize = 20;
/// No host allows longer ones.
pub(super) const LONGEST_NAME: usize = 250;

/// A look at the branches of one app. There is never more than one that runs and one that waits, so
/// an app holds at most one place in the queue, however many messages arrive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchJob {
    /// The app that gets the previews.
    pub service_id: String,
    pub pushes: Vec<BranchPush>,
    /// Branches with an open preview that the host did not list, and since when.
    pub missing: BTreeMap<String, i64>,
}

/// What a message said about a branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchPush {
    pub branch: String,
    pub commit: String,
    pub message: Option<String>,
    /// Whether a person asked for a preview of it.
    #[serde(default)]
    pub asked: bool,
    /// How often it was looked for already, and when it is due again.
    pub tries: usize,
    pub at: i64,
}

impl BranchJob {
    /// Takes over what already waits. A new push replaces an older one of the same branch, and one
    /// that is only looked for again gives way.
    fn join(&mut self, waiting: Self) {
        let new = std::mem::replace(&mut self.pushes, waiting.pushes);
        for mut push in new {
            let same = self.pushes.iter().position(|old| old.branch == push.branch);
            match same {
                Some(index) if push.tries == 0 => {
                    push.asked |= self.pushes[index].asked;
                    self.pushes[index] = push;
                }
                Some(index) => self.pushes[index].asked |= push.asked,
                None if self.pushes.len() < MOST_WAITING => self.pushes.push(push),
                None => tracing::warn!("too many branches of {} wait already", self.service_id),
            }
        }
        for (branch, since) in waiting.missing {
            self.missing.entry(branch).or_insert(since);
        }
    }
}

/// Saves a job for every app that wants a preview of this branch, and says how many there are. Wake
/// `engine` afterwards.
pub async fn pushed(cx: &Cx, connection: &connections::Model, pushed: &Pushed) -> Result<usize> {
    let too_long = pushed.branch.len() > LONGEST_NAME || pushed.commit.len() > LONGEST_NAME;
    if pushed.branch.starts_with(TAGS) || too_long {
        return Ok(0);
    }
    let mut wants = Vec::new();
    // Such as one that a person asked for.
    let rows = open_of_branches(cx).await?;
    let open =
        |id: &str| rows.iter().any(|row| row.service_id == id && row.branch == pushed.branch);
    for (found, source) in apps_of(cx, connection, Some(&pushed.repo)).await? {
        let wanted = Wanted::read(cx.db.read(), &found.service.id).await?;
        // Without a branch it is the main one, which only `engine` can find out.
        let own = source.tag_pattern.is_none() && source.branch.as_ref() == Some(&pushed.branch);
        if !own && (wanted.branches.take(&pushed.branch) || open(&found.service.id)) {
            wants.push(found.service);
        }
    }
    if !wants.is_empty() {
        let now = cx.clock.now_ms();
        let push = BranchPush {
            branch: pushed.branch.clone(),
            commit: pushed.commit.clone(),
            message: pushed.message.as_deref().and_then(first_line),
            asked: false,
            tries: 0,
            at: now,
        };
        let tx = cx.db.begin_write().await?;
        for service in &wants {
            let pushes = vec![push.clone()];
            let job = BranchJob { service_id: service.id.clone(), pushes, ..Default::default() };
            save_job(&tx, &service.server_id, job, now).await?;
        }
        tx.commit().await?;
    }
    let mut count = wants.len();
    if SEVERAL_BRANCHES.contains(&&*connection.provider) {
        count += look_later(cx, connection).await?;
    }
    Ok(count)
}

/// Looks again at all branches with an open preview, after a message that does not say what it is
/// about, such as for a deleted branch.
pub async fn look_later(cx: &Cx, connection: &connections::Model) -> Result<usize> {
    let open = open_of_branches(cx).await?;
    if open.is_empty() {
        return Ok(0);
    }
    let mut apps = apps_of(cx, connection, None).await?;
    apps.retain(|(found, _)| open.iter().any(|row| row.service_id == found.service.id));
    if apps.is_empty() {
        return Ok(0);
    }
    let tx = cx.db.begin_write().await?;
    for (found, _) in &apps {
        let job = BranchJob { service_id: found.service.id.clone(), ..Default::default() };
        save_job(&tx, &found.service.server_id, job, cx.clock.now_ms()).await?;
    }
    tx.commit().await?;
    Ok(apps.len())
}

/// The open previews of branches of all apps.
pub async fn open_of_branches(cx: &Cx) -> Result<Vec<previews::Model>> {
    let rows = previews::Entity::find()
        .filter(previews::Column::PullRequest.eq(OF_BRANCH))
        .filter(previews::Column::ClosedAt.is_null());
    Ok(rows.all(cx.db.read()).await?)
}

/// Fails if no other branch of this app can wait. A message of a Git host is left out then, but a
/// person gets an answer.
pub(super) async fn free_line(tx: &WriteTx, service_id: &str, branch: &str) -> Result<()> {
    let Some(row) = waiting(tx, service_id).await? else { return Ok(()) };
    let job: BranchJob = serde_json::from_value(row.payload.0).internal()?;
    if job.pushes.len() < MOST_WAITING || job.pushes.iter().any(|push| push.branch == branch) {
        return Ok(());
    }
    let message = format!("{MOST_WAITING} branches of this app already wait. Try again later.");
    Err(Error::conflict(message))
}

fn group(service_id: &str) -> String {
    format!("{BRANCHES}:{service_id}")
}

async fn waiting(tx: &WriteTx, service_id: &str) -> Result<Option<jobs::Model>> {
    let waiting = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group(service_id)))
        .filter(jobs::Column::State.eq(JobState::Waiting));
    Ok(waiting.one(&**tx).await?)
}

/// Saves the job, together with the one of the same app that waits already.
pub async fn save_job(
    tx: &WriteTx,
    server_id: &str,
    mut job: BranchJob,
    run_at_ms: i64,
) -> Result<()> {
    let group = group(&job.service_id);
    let waiting = waiting(tx, &job.service_id).await?;
    if let Some(row) = &waiting {
        job.join(serde_json::from_value(row.payload.0.clone()).internal()?);
    }
    let mut payload = serde_json::to_value(job).internal()?;
    payload["handler"] = json!(BRANCHES);
    if let Some(row) = waiting {
        let run_at_ms = run_at_ms.min(row.run_at);
        let mut row = row.into_active_model();
        row.payload = Set(Json(payload));
        row.run_at = Set(run_at_ms);
        row.update(&**tx).await?;
        return Ok(());
    }
    let new = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms,
    };
    queue::enqueue(tx, new).await.map(drop)
}
