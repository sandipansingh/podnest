//! Sends the messages that wait in the job queue. They are written by
//! `podnest_actions::areas::notifications::send`, which every area may use.

use std::time::Duration;

use podnest_actions::{
    areas::notifications::{Payload, enqueue, notifier, read_settings},
    instance_team,
};
use podnest_core::{Clock, Error, OrInternal, Result, SecretBox};
use podnest_db::{Db, entities::notification_targets, queue::Job, sea_orm::EntityTrait};
use podnest_integrations::notifications::{Fact, Level, Notice};
use serde::Deserialize;
use serde_json::Value;

pub use podnest_actions::areas::notifications::HANDLER;

/// How long to wait after each failed try. After the last one it is given up.
const TRY_AGAIN_AFTER: [Duration; 3] =
    [Duration::from_secs(60), Duration::from_secs(5 * 60), Duration::from_secs(30 * 60)];

/// Handles one job. If the target does not take the message, a new job tries it again later, and
/// this one fails with the reason.
pub async fn deliver(db: &Db, secrets: &SecretBox, clock: &dyn Clock, job: &Job) -> Result<()> {
    let mut payload: Payload = serde_json::from_value(job.payload.clone()).internal()?;
    let target =
        notification_targets::Entity::find_by_id(&payload.target_id).one(db.read()).await?;
    // Deleted since.
    let Some(target) = target else { return Ok(()) };
    let notice = read(&payload.notice)?;
    let Err(error) = hand_over(db, secrets, &target, &notice).await else { return Ok(()) };
    match TRY_AGAIN_AFTER.get(payload.failed_tries) {
        _ if payload.once => {}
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
    if let Error::Internal(cause) = &error {
        tracing::error!("could not send {} to {}: {cause:#}", notice.event, target.id);
    }
    // The reason is saved with the job, and a person who sends a test sees it.
    Err(Error::conflict(error.public_message()))
}

async fn hand_over(
    db: &Db,
    secrets: &SecretBox,
    target: &notification_targets::Model,
    notice: &Notice,
) -> Result<()> {
    let settings = read_settings(secrets, target)?;
    // Only that team may have messages sent into the server's own network.
    let first_team = instance_team(db.read()).await? == target.team_id;
    notifier(&target.provider, settings, first_team)?.send(notice).await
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
