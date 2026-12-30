//! Messages to a team, such as "my-shop is down". Every area may send one.
//!
//! A message is saved as one job per target, in the same transaction as what it is about. So a
//! restart loses none, and a target that does not answer holds up nobody else.

use std::{collections::BTreeMap, time::Duration};

use anyhow::Context;
use podnest_core::{Clock, OrInternal, Result, Secret, SecretBox};
use podnest_db::{
    Db, WriteTx,
    entities::{notification_targets, servers},
    kinds::ServerKind,
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::{
    notifications::{Fact, Level, Notice, Notifier},
    open,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `payload["handler"]` of the jobs. Their kind is `Check`.
pub const HANDLER: &str = "notify";

/// How long to wait after each failed try. After the last one it is given up.
const TRY_AGAIN_AFTER: [Duration; 3] =
    [Duration::from_secs(60), Duration::from_secs(5 * 60), Duration::from_secs(30 * 60)];

#[derive(Serialize, Deserialize)]
struct Payload {
    handler: String,
    target_id: String,
    failed_tries: usize,
    /// A `Notice`.
    notice: Value,
}

/// Sends a message to the team's targets that want its event. Wake `engine` after the commit.
///
/// It is kept in the job queue, so it must not hold a secret.
pub async fn send(tx: &WriteTx, clock: &dyn Clock, team_id: &str, notice: &Notice) -> Result<()> {
    let targets = notification_targets::Entity::find()
        .filter(notification_targets::Column::TeamId.eq(team_id))
        .all(&**tx)
        .await?;
    for target in targets.iter().filter(|target| wants(&target.events.0, &notice.event)) {
        let payload = Payload {
            handler: HANDLER.to_owned(),
            target_id: target.id.clone(),
            failed_tries: 0,
            notice: serde_json::to_value(notice).internal()?,
        };
        enqueue(tx, payload, clock.now_ms()).await?;
    }
    Ok(())
}

/// `events` is a list such as `["*"]`, `["site.*", "deploy.failed"]`.
fn wants(events: &Value, event: &str) -> bool {
    let matches = |wanted: &str| match wanted.strip_suffix('*') {
        Some(start) => event.starts_with(start),
        None => event == wanted,
    };
    events.as_array().is_some_and(|all| all.iter().filter_map(Value::as_str).any(matches))
}

async fn enqueue(tx: &WriteTx, payload: Payload, run_at_ms: i64) -> Result<()> {
    // Messages leave from the server that Podnest runs on.
    let server = servers::Entity::find()
        .filter(servers::Column::Kind.eq(ServerKind::Local))
        .one(&**tx)
        .await?
        .context("Podnest's own server is missing in the database")?;
    let job = NewJob {
        kind: JobKind::Check,
        payload: serde_json::to_value(payload).internal()?,
        server_id: server.id,
        group_key: None,
        run_at_ms,
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Handles one job. If the target does not take the message, a new job tries it again later, and
/// this one fails with the reason.
pub async fn deliver(db: &Db, secrets: &SecretBox, clock: &dyn Clock, job: &Job) -> Result<()> {
    let mut payload: Payload = serde_json::from_value(job.payload.clone()).internal()?;
    let target =
        notification_targets::Entity::find_by_id(&payload.target_id).one(db.read()).await?;
    // Deleted since.
    let Some(target) = target else { return Ok(()) };
    let notice = read(&payload.notice)?;
    let Err(error) = hand_over(secrets, &target, &notice).await else { return Ok(()) };
    match TRY_AGAIN_AFTER.get(payload.failed_tries) {
        Some(wait) => {
            payload.failed_tries += 1;
            let tx = db.begin_write().await?;
            enqueue(&tx, payload, clock.now_ms() + wait.as_millis() as i64).await?;
            tx.commit().await?;
        }
        None => {
            tracing::error!("gave up sending {} to {}: {error}", notice.event, target.id);
        }
    }
    Err(error)
}

async fn hand_over(
    secrets: &SecretBox,
    target: &notification_targets::Model,
    notice: &Notice,
) -> Result<()> {
    let place = format!("notification_targets:{}", target.id);
    let settings = secrets.open(target.settings_sealed.as_str(), &place)?;
    let settings: BTreeMap<String, Secret> = serde_json::from_slice(&settings).internal()?;
    open::<dyn Notifier>(&target.provider, settings)?.send(notice).await
}

/// `Notice` itself can only be written.
fn read(json: &Value) -> Result<Notice> {
    #[derive(Deserialize)]
    struct Saved {
        event: String,
        level: String,
        title: String,
        text: String,
        facts: Vec<SavedFact>,
        url: Option<String>,
        at_ms: i64,
    }
    #[derive(Deserialize)]
    struct SavedFact {
        name: String,
        value: String,
    }
    let saved = Saved::deserialize(json).internal()?;
    let facts = saved.facts.into_iter().map(|fact| Fact { name: fact.name, value: fact.value });
    Ok(Notice {
        event: saved.event,
        level: match saved.level.as_str() {
            "success" => Level::Success,
            "warning" => Level::Warning,
            "error" => Level::Error,
            _ => Level::Info,
        },
        title: saved.title,
        text: saved.text,
        facts: facts.collect(),
        url: saved.url,
        at_ms: saved.at_ms,
    })
}
