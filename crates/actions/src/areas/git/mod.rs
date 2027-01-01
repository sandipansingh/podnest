//! What `web` tells `engine` after a push. The deploy itself is the action `deploys.create`.

pub mod deploy_hooks;
pub mod health;
pub mod renames;
#[cfg(test)]
mod tests;
pub mod webhooks;

use podnest_core::{OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, jobs, sources},
    kinds::{EnvironmentKind, JobState, SourceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Actor, Change, Cx,
    areas::{
        connections::is_github_com,
        previews,
        services::{Found, is_by_hand},
    },
    record,
};

/// The name of the job's handler.
pub const HANDLER: &str = "git.push";

/// What the message of a commit holds, in any case, if a push of it is not to be deployed.
pub const SKIP: [&str; 5] = ["[skip ci]", "[ci skip]", "[no ci]", "[skip cd]", "[skip deploy]"];

/// Asks `engine` to deploy the newest commit of a service's branch, if it is a new one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushJob {
    pub service_id: String,
    /// Empty means the repository's main branch. A tag is written with its whole name, such as
    /// `refs/tags/v1`.
    pub branch: Option<String>,
    /// Empty if Podnest looks by itself, without a push it knows of.
    pub commit: Option<String>,
    pub message: Option<String>,
    /// How often it was looked for already.
    #[serde(default)]
    pub tries: usize,
    /// The commits of pushes that this one replaced while they waited, the newest first. One of them
    /// is deployed if the newest commit says that it is not to be.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<String>,
}

impl PushJob {
    /// Keeps the commits of a push that gives way to this one.
    fn remember(&mut self, other: Self) {
        for commit in other.commit.into_iter().chain(other.earlier) {
            if self.commit.as_ref() != Some(&commit)
                && !self.earlier.contains(&commit)
                && self.earlier.len() < MOST_EARLIER
            {
                self.earlier.push(commit);
            }
        }
    }
}

fn payload(push: &PushJob) -> Result<Value> {
    let mut payload = serde_json::to_value(push).internal()?;
    payload["handler"] = json!(HANDLER);
    Ok(payload)
}

/// A push that a Git host told about, with its signature checked.
#[derive(Clone, Debug)]
pub struct Pushed {
    pub repo: String,
    /// A tag is written with its whole name, such as `refs/tags/v1`.
    pub branch: String,
    pub commit: String,
    pub message: Option<String>,
}

/// The start of a tag's whole name.
pub const TAGS: &str = "refs/tags/";

/// Whether a tag fits a pattern, in which `*` is any text and `?` is one character.
pub fn fits(pattern: &str, tag: &str) -> bool {
    let (pattern, tag): (Vec<_>, Vec<_>) = (pattern.chars().collect(), tag.chars().collect());
    let (mut p, mut t) = (0, 0);
    // The last `*`, and how much of the tag it takes so far.
    let mut star = None;
    while t < tag.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == '?' || c == tag[t] => (p, t) = (p + 1, t + 1),
            _ => {
                let Some((at, taken)) = star else { return false };
                star = Some((at, taken + 1));
                (p, t) = (at + 1, taken + 1);
            }
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// These tell about all branches of a push in one message, but `read_hook` gives only the first. So
/// Podnest also looks at the services that follow another branch.
pub(crate) const SEVERAL_BRANCHES: [&str; 2] = ["azure_devops", "bitbucket"];

/// Saves a job for every service that the push is for, and says how many there are. Wake `engine`
/// afterwards. `actor` is only for the history.
pub async fn received(
    cx: &Cx,
    actor: &Actor,
    connection: &connections::Model,
    pushed: &Pushed,
) -> Result<usize> {
    let mut wanted = Condition::any().add(sources::Column::ConnectionId.eq(&connection.id));
    if is_github_com(&cx.secrets, connection) {
        // A public repository needs no connection to be read, but its pushes count as well.
        let open = Condition::all()
            .add(sources::Column::Kind.eq(SourceKind::Github))
            .add(sources::Column::ConnectionId.is_null());
        wanted = wanted.add(open);
    }
    let several = SEVERAL_BRANCHES.contains(&&*connection.provider);
    let mut services = Vec::new();
    for source in sources::Entity::find().filter(wanted).all(cx.db.read()).await? {
        // The hosts do not care about upper and lower case in names.
        let same = source.repo.is_some_and(|repo| repo.eq_ignore_ascii_case(&pushed.repo));
        // Without a branch it is the main one, which only `engine` can find out.
        let follows = match (&source.tag_pattern, pushed.branch.strip_prefix(TAGS)) {
            (Some(pattern), Some(tag)) => fits(pattern, tag),
            (None, None) => source.branch.as_ref().is_none_or(|branch| *branch == pushed.branch),
            _ => false,
        };
        if !same || !(follows || several) {
            continue;
        }
        let Ok(found) = Found::find_active(cx.db.read(), &source.service_id).await else {
            continue;
        };
        // It first takes over what has changed in its app. See `areas::previews::pushed`.
        let of_branch = found.place.environment.kind == EnvironmentKind::Preview
            && previews::is_of_branch(cx.db.read(), &found.place.environment.id).await?;
        if found.place.project.team_id == connection.team_id
            && !of_branch
            && !is_by_hand(&found.service)
        {
            services.push((found, source.branch, follows));
        }
    }
    if services.is_empty() {
        return Ok(0);
    }
    let tx = cx.db.begin_write().await?;
    for (found, branch, follows) in &services {
        let (service_id, server_id) = (found.service.id.clone(), &found.service.server_id);
        if !follows {
            let look = PushJob { service_id, branch: branch.clone(), ..Default::default() };
            enqueue(&tx, server_id, &look, cx.clock.now_ms()).await?;
            continue;
        }
        let after = json!({
            "repo": pushed.repo, "branch": pushed.branch, "commit": pushed.commit,
        });
        let change = Change { after, ..Default::default() };
        record(&tx, actor, "git.push", &found.target(), &change).await?;
        let push = PushJob {
            service_id,
            branch: Some(pushed.branch.clone()),
            commit: Some(pushed.commit.clone()),
            message: pushed.message.as_deref().and_then(first_line),
            ..Default::default()
        };
        enqueue(&tx, server_id, &push, cx.clock.now_ms()).await?;
    }
    tx.commit().await?;
    Ok(services.len())
}

pub(crate) fn first_line(message: &str) -> Option<String> {
    let line = message.lines().next()?.trim();
    (!line.is_empty()).then(|| line.chars().take(500).collect())
}

/// Enough for a row of quick pushes.
const MOST_EARLIER: usize = 10;

/// Saves the job. Of those for the same branch only one waits. A new push replaces it. A repeated
/// one gives way to another push, and a look without a push gives way to everything.
pub async fn enqueue(tx: &WriteTx, server_id: &str, push: &PushJob, run_at_ms: i64) -> Result<()> {
    let branch = push.branch.as_deref().unwrap_or_default();
    let group = format!("{HANDLER}:{}:{branch}", push.service_id);
    let waits = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(&group))
        .filter(jobs::Column::State.eq(JobState::Waiting));
    let waits = waits.one(&**tx).await?;
    let mut push = push.clone();
    if let Some(job) = waits {
        let mut before: PushJob = serde_json::from_value(job.payload.0.clone()).internal()?;
        if push.commit.is_none() {
            return Ok(());
        }
        if push.tries > 0 && before.commit.is_some() {
            before.remember(push);
            let mut job: jobs::ActiveModel = job.into_active_model();
            job.payload = Set(Json(payload(&before)?));
            job.update(&**tx).await?;
            return Ok(());
        }
        push.remember(before);
    }
    queue::cancel_waiting(tx, &group).await?;
    let job = NewJob {
        kind: JobKind::Check,
        payload: payload(&push)?,
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms,
    };
    queue::enqueue(tx, job).await.map(drop)
}
