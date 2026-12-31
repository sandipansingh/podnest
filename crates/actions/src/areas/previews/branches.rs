//! Pushes to branches without a pull request. A message only says that it is time to look: `engine`
//! asks the host which branches there are, and makes, updates or closes the previews.

use podnest_core::{OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, jobs, previews},
    kinds::JobState,
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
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

/// What to look at. Without a branch, it is every one that has an open preview.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchJob {
    /// The app that gets the previews.
    pub service_id: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub message: Option<String>,
    /// How often it was looked for already.
    #[serde(default)]
    pub tries: usize,
}

/// Saves a job for every app that wants a preview of this branch, and says how many there are. Wake
/// `engine` afterwards.
pub async fn pushed(cx: &Cx, connection: &connections::Model, pushed: &Pushed) -> Result<usize> {
    if pushed.branch.starts_with(TAGS) {
        return Ok(0);
    }
    let mut wants = Vec::new();
    for (found, source) in apps_of(cx, connection, Some(&pushed.repo)).await? {
        let wanted = Wanted::read(cx.db.read(), &found.service.id).await?;
        // Without a branch it is the main one, which only `engine` can find out.
        let own = source.tag_pattern.is_none() && source.branch.as_ref() == Some(&pushed.branch);
        if wanted.branches.take(&pushed.branch) && !own {
            wants.push(found.service);
        }
    }
    if !wants.is_empty() {
        let tx = cx.db.begin_write().await?;
        for service in &wants {
            let job = BranchJob {
                service_id: service.id.clone(),
                branch: Some(pushed.branch.clone()),
                commit: Some(pushed.commit.clone()),
                message: pushed.message.as_deref().and_then(first_line),
                tries: 0,
            };
            save_job(&tx, &service.server_id, &job, cx.clock.now_ms()).await?;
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
        save_job(&tx, &found.service.server_id, &job, cx.clock.now_ms()).await?;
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

/// Saves the job. Of those for the same branch only one waits: a new push replaces it, and a look
/// gives way.
pub async fn save_job(
    tx: &WriteTx,
    server_id: &str,
    job: &BranchJob,
    run_at_ms: i64,
) -> Result<()> {
    let branch = job.branch.as_deref().unwrap_or_default();
    let group = format!("{BRANCHES}:{}:{branch}", job.service_id);
    if job.commit.is_none() || job.tries > 0 {
        let waits = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(&group))
            .filter(jobs::Column::State.eq(JobState::Waiting));
        if waits.one(&**tx).await?.is_some() {
            return Ok(());
        }
    }
    queue::cancel_waiting(tx, &group).await?;
    let mut payload = serde_json::to_value(job).internal()?;
    payload["handler"] = json!(BRANCHES);
    let new = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms,
    };
    queue::enqueue(tx, new).await.map(drop)
}
