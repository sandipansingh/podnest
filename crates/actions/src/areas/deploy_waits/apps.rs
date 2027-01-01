//! Lets an app wait until other apps of its environment are live. Off by default.
//!
//! It only counts when they are deployed at the same time, such as by one push or by "Deploy all".
//! `engine` asks [`look`] before it starts a deploy.

use podnest_db::{
    entities::{jobs, services},
    kinds::{DeployState, DeployTrigger, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveModelTrait, IntoActiveModel},
};

use super::*;
use crate::areas::{
    deploys::{RUNNING, deploy_group},
    git,
};

const APPS: &str = "deploy_after:";
const MOST: usize = 20;
/// As long as Podnest looks at the tests of a commit.
const LONGEST_MS: i64 = LOOKS_MS;
/// What a job keeps: which services were deployed at the same time, and since when it waits.
const SEEN: &str = "after";
const SINCE: &str = "after_since";

/// The services that this one waits for. They can be gone by now, or in another environment.
pub async fn apps_before(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<String>> {
    Ok(read(db, APPS, service_id).await?.unwrap_or_default())
}

#[derive(Debug, Serialize)]
pub struct AppsBefore {
    pub services: Vec<String>,
}

/// Names the services that go live before this one. An empty list switches it off.
#[derive(Debug, Serialize, Deserialize)]
pub struct SetAppsBefore {
    pub service_id: String,
    pub services: Vec<String>,
}

register_action!(SetAppsBefore);

impl SetAppsBefore {
    /// Each one once, always in the same order.
    fn list(&self) -> Vec<String> {
        let mut all = self.services.clone();
        all.sort();
        all.dedup();
        all
    }

    async fn check(&self, tx: &WriteTx) -> Result<()> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let wrong = |reason: &str| Error::invalid("services", reason);
        if !has_deploys(found.service.kind) {
            return Err(Error::conflict("Only apps and Compose projects are deployed."));
        }
        let list = self.list();
        if list.len() > MOST {
            return Err(wrong("An app can wait for at most 20 others."));
        }
        if list.contains(&self.service_id) {
            return Err(wrong("An app cannot wait for itself."));
        }
        for id in &list {
            let other = beside(&**tx, &found.service.environment_id, id).await?;
            let Some(other) = other else {
                return Err(wrong("Choose apps or Compose projects of the same environment."));
            };
            if waits_for(tx, &other.id, &self.service_id).await? {
                return Err(wrong(&format!(
                    "\"{}\" waits for this one already, maybe through another app. Each would wait \
                     for the other.",
                    other.name
                )));
            }
        }
        Ok(())
    }
}

fn has_deploys(kind: ServiceKind) -> bool {
    matches!(kind, ServiceKind::App | ServiceKind::Compose)
}

async fn beside(
    db: &impl ConnectionTrait,
    environment_id: &str,
    id: &str,
) -> Result<Option<services::Model>> {
    let row = services::Entity::find_by_id(id)
        .filter(services::Column::EnvironmentId.eq(environment_id))
        .filter(services::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    Ok(row.filter(|row| has_deploys(row.kind)))
}

/// Whether `from` waits for `to`, also through others. One in the bin counts, because it can return.
async fn waits_for(tx: &WriteTx, from: &str, to: &str) -> Result<bool> {
    let (mut open, mut seen) = (vec![from.to_owned()], Vec::new());
    while let Some(id) = open.pop() {
        if id == to {
            return Ok(true);
        }
        if !seen.contains(&id) {
            open.extend(apps_before(&**tx, &id).await?);
            seen.push(id);
        }
    }
    Ok(false)
}

#[async_trait]
impl Action for SetAppsBefore {
    const NAME: &'static str = "deploy_waits.set_apps";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = AppsBefore;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check(tx).await?;
        Ok(Change {
            before: json!({ "waits_for": apps_before(&**tx, &self.service_id).await? }),
            after: json!({ "waits_for": self.list() }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(AppsBefore, Undo)> {
        // Again, because two people can change two apps at the same time.
        self.check(tx).await?;
        let before = apps_before(&**tx, &self.service_id).await?;
        let services = self.list();
        let wanted = (!services.is_empty()).then_some(&services);
        save(tx, APPS, &self.service_id, wanted).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "services": before }),
            expects: json!({ "waits_for": services }),
        };
        Ok((AppsBefore { services }, undo))
    }
}

/// Notes in the job of a new deploy which of the apps before it are being deployed right now. They
/// can be over before `engine` looks for the first time, because a server builds one at a time.
pub(crate) async fn note(
    tx: &WriteTx,
    service_id: &str,
    payload: &mut serde_json::Value,
) -> Result<()> {
    let mut seen = Vec::new();
    for id in apps_before(&**tx, service_id).await? {
        if newest(tx, &id).await?.is_some_and(|newest| RUNNING.contains(&newest.state)) {
            seen.push(id);
        }
    }
    if !seen.is_empty() {
        payload[SEEN] = json!(seen);
    }
    Ok(())
}

async fn newest(tx: &WriteTx, service_id: &str) -> Result<Option<deploys::Model>> {
    Ok(deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .order_by_desc(deploys::Column::Number)
        .one(&**tx)
        .await?)
}

/// Whether a deploy may start.
#[derive(Debug, PartialEq, Eq)]
pub enum Look {
    Go,
    /// Another job looks again in a moment.
    Wait,
    /// It must not go live, and why.
    Refuse(String),
}

/// Looks at the apps that go live before this one. `payload` is that of the deploy's job. Nobody
/// changes anything here, so it is not an action.
pub async fn look(cx: &Cx, payload: &serde_json::Value) -> Result<Look> {
    let Some(deploy_id) = payload["deploy_id"].as_str() else { return Ok(Look::Go) };
    let db = cx.db.read();
    let Some(row) = deploys::Entity::find_by_id(deploy_id).one(db).await? else {
        return Ok(Look::Go);
    };
    // One that was interrupted has begun already.
    if row.state != DeployState::Queued || apps_before(db, &row.service_id).await?.is_empty() {
        return Ok(Look::Go);
    }

    let tx = cx.db.begin_write().await?;
    let row = deploys::Entity::find_by_id(deploy_id).one(&*tx).await?;
    let Some(row) = row.filter(|row| row.state == DeployState::Queued) else {
        return Ok(Look::Go);
    };
    let service = Found::find_active(&*tx, &row.service_id).await?.service;
    let now = cx.clock.now_ms();
    let mut seen: Vec<String> = serde_json::from_value(payload[SEEN].clone()).unwrap_or_default();
    let mut waits = Vec::new();
    for id in apps_before(&*tx, &row.service_id).await? {
        let Some(other) = beside(&*tx, &service.environment_id, &id).await? else { continue };
        match newest(&tx, &id).await? {
            Some(newest) if RUNNING.contains(&newest.state) => {
                if !seen.contains(&id) {
                    seen.push(id);
                }
                waits.push(other.name);
            }
            _ if row.trigger == DeployTrigger::Push && has_push(&tx, &id).await? => {
                waits.push(other.name);
            }
            // One that failed a while ago has nothing to do with this deploy.
            Some(newest)
                if newest.state != DeployState::Ready
                    && (seen.contains(&id) || newest.id > row.id) =>
            {
                return Ok(Look::Refuse(format!(
                    "\"{}\" did not go live, and this app waits for it. So this version was not \
                     deployed.",
                    other.name
                )));
            }
            _ => {}
        }
    }
    let since = payload[SINCE].as_i64().unwrap_or(now);
    if waits.is_empty() {
        explain(&tx, row, None).await?;
        tx.commit().await?;
        return Ok(Look::Go);
    }
    let names = waits.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(" and ");
    if now - since >= LONGEST_MS {
        return Ok(Look::Refuse(format!(
            "{names} did not go live within 2 hours, and this app waits for that. So this version \
             was not deployed."
        )));
    }
    explain(&tx, row, Some(format!("It waits until {names} is live."))).await?;
    let mut payload = payload.clone();
    payload[SEEN] = json!(seen);
    payload[SINCE] = since.into();
    let pause = if now - since < 60_000 { 2_000 } else { 10_000 };
    // A new job and not this one again, because each start of a job counts as a try.
    let job = NewJob {
        kind: JobKind::Deploy,
        payload,
        server_id: service.server_id,
        group_key: Some(deploy_group(&service.id)),
        run_at_ms: now + pause,
    };
    queue::enqueue(&tx, job).await?;
    tx.commit().await?;
    Ok(Look::Wait)
}

async fn explain(tx: &WriteTx, row: deploys::Model, reason: Option<String>) -> Result<()> {
    if row.reason != reason {
        let mut row = row.into_active_model();
        row.reason = Set(reason);
        row.update(&**tx).await?;
    }
    Ok(())
}

/// Whether Podnest still works on a push to this service, which may become a deploy. One that waits
/// for its tests counts too.
async fn has_push(tx: &WriteTx, service_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.starts_with(format!("{}:{service_id}:", git::HANDLER)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&**tx)
        .await?;
    Ok(open.iter().any(|job| !job.payload.0["commit"].is_null()))
}

#[cfg(test)]
mod tests;
