//! What `web` tells `engine` after a push. The deploy itself is the action `deploys.create`.

use podnest_core::{OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, jobs, sources},
    kinds::{JobState, SourceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Actor, Change, Cx, areas::services::Found, record};

/// The name of the job's handler.
pub const HANDLER: &str = "git.push";

/// Asks `engine` to deploy the newest commit of a service's branch, if it is a new one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushJob {
    pub service_id: String,
    /// Empty means the repository's main branch.
    pub branch: Option<String>,
    /// Empty if Podnest looks by itself, without a push it knows of.
    pub commit: Option<String>,
    pub message: Option<String>,
    /// How often it was looked for already.
    #[serde(default)]
    pub tries: usize,
}

/// A push that a Git host told about, with its signature checked.
#[derive(Clone, Debug)]
pub struct Pushed {
    pub repo: String,
    pub branch: String,
    pub commit: String,
    pub message: Option<String>,
}

/// Saves a job for every service that the push is for, and says how many there are. Wake `engine`
/// afterwards. `actor` is only for the history.
pub async fn received(
    cx: &Cx,
    actor: &Actor,
    connection: &connections::Model,
    pushed: &Pushed,
) -> Result<usize> {
    let mut wanted = Condition::any().add(sources::Column::ConnectionId.eq(&connection.id));
    if connection.provider == "github" {
        // A public repository needs no connection to be read, but its pushes count as well.
        let open = Condition::all()
            .add(sources::Column::Kind.eq(SourceKind::Github))
            .add(sources::Column::ConnectionId.is_null());
        wanted = wanted.add(open);
    }
    let mut services = Vec::new();
    for source in sources::Entity::find().filter(wanted).all(cx.db.read()).await? {
        // The hosts do not care about upper and lower case in names.
        let same = source.repo.is_some_and(|repo| repo.eq_ignore_ascii_case(&pushed.repo));
        // Without a branch it is the main one, which only `engine` can find out.
        let follows = source.branch.is_none_or(|branch| branch == pushed.branch);
        if !same || !follows || source.tag_pattern.is_some() {
            continue;
        }
        let Ok(found) = Found::find_active(cx.db.read(), &source.service_id).await else {
            continue;
        };
        if found.place.project.team_id == connection.team_id {
            services.push(found);
        }
    }
    if services.is_empty() {
        return Ok(0);
    }
    let tx = cx.db.begin_write().await?;
    for found in &services {
        let after = json!({
            "repo": pushed.repo, "branch": pushed.branch, "commit": pushed.commit,
        });
        let change = Change { after, ..Default::default() };
        record(&tx, actor, "git.push", &found.target(), &change).await?;
        let push = PushJob {
            service_id: found.service.id.clone(),
            branch: Some(pushed.branch.clone()),
            commit: Some(pushed.commit.clone()),
            message: pushed.message.as_deref().and_then(first_line),
            tries: 0,
        };
        enqueue(&tx, &found.service.server_id, &push, cx.clock.now_ms()).await?;
    }
    tx.commit().await?;
    Ok(services.len())
}

fn first_line(message: &str) -> Option<String> {
    let line = message.lines().next()?.trim();
    (!line.is_empty()).then(|| line.chars().take(500).collect())
}

/// Saves the job. One that waits for the same branch does the same work, so only one stays: the
/// message of a real push replaces it, and a repeated look gives way to it.
pub async fn enqueue(tx: &WriteTx, server_id: &str, push: &PushJob, run_at_ms: i64) -> Result<()> {
    let branch = push.branch.as_deref().unwrap_or_default();
    let group = format!("{HANDLER}:{}:{branch}", push.service_id);
    if push.commit.is_none() || push.tries > 0 {
        let waits = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(&group))
            .filter(jobs::Column::State.eq(JobState::Waiting));
        if waits.one(&**tx).await?.is_some() {
            return Ok(());
        }
    }
    queue::cancel_waiting(tx, &group).await?;
    let mut payload = serde_json::to_value(push).internal()?;
    payload["handler"] = json!(HANDLER);
    let job = NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms,
    };
    queue::enqueue(tx, job).await.map(drop)
}
