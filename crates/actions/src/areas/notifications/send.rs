//! Messages to a team, such as "my-shop is down". Every area may send one.
//!
//! A message is saved as one job per target, in the same transaction as what it is about. So a
//! restart loses none, and a target that does not answer holds up nobody else. `engine` sends it,
//! in `podnest_engine::monitoring::notify`.

use std::collections::BTreeSet;

use anyhow::Context;
use async_trait::async_trait;
use podnest_core::{Clock, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{notification_targets, servers},
    kinds::ServerKind,
    queue::{self, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::{Level, Notice};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{find, only, target_of};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// `payload["handler"]` of the jobs. Their kind is `Check`.
pub const HANDLER: &str = "notify";

/// What such a job holds.
#[derive(Serialize, Deserialize)]
pub struct Payload {
    pub handler: String,
    pub target_id: String,
    pub failed_tries: usize,
    /// Tests are sent once. Somebody is waiting for the result.
    #[serde(default)]
    pub once: bool,
    /// A `Notice`.
    pub notice: Value,
}

impl Payload {
    fn new(target_id: &str, notice: &Notice) -> Result<Self> {
        Ok(Self {
            handler: HANDLER.to_owned(),
            target_id: target_id.to_owned(),
            failed_tries: 0,
            once: false,
            notice: serde_json::to_value(notice).internal()?,
        })
    }
}

/// Sends a message that is about no app, such as one about a server, to the team's targets that want
/// its event. Those that hear only about some apps do not get it. Wake `engine` after the commit.
///
/// It is kept in the job queue, so it must not hold a secret.
pub async fn send(tx: &WriteTx, clock: &dyn Clock, team_id: &str, notice: &Notice) -> Result<()> {
    send_about(tx, clock, team_id, None, notice).await
}

/// The same for a message about one service. Always name it, or those who hear only about that app
/// miss the message.
pub async fn send_about(
    tx: &WriteTx,
    clock: &dyn Clock,
    team_id: &str,
    service_id: Option<&str>,
    notice: &Notice,
) -> Result<()> {
    let targets = notification_targets::Entity::find()
        .filter(notification_targets::Column::TeamId.eq(team_id))
        .all(&**tx)
        .await?;
    let wanting: Vec<_> =
        targets.iter().filter(|target| wants(&target.events.0, &notice.event)).collect();
    let only = only::of_all(&**tx, wanting.iter().map(|target| &*target.id)).await?;
    let about = match service_id {
        Some(id) if !only.is_empty() => only::about(tx, id).await?,
        _ => BTreeSet::new(),
    };
    for target in wanting {
        if only.get(&target.id).is_some_and(|only| !only.iter().any(|id| about.contains(id))) {
            continue;
        }
        enqueue(tx, Payload::new(&target.id, notice)?, clock.now_ms()).await?;
    }
    Ok(())
}

/// A deploy worked. This is news for some teams and noise for most, so a place gets it only if its
/// events name it.
pub const DEPLOY_LIVE: &str = "deploy.live";

/// `events` is a list such as `["*"]` or `["site.*", "deploy.failed"]`.
fn wants(events: &Value, event: &str) -> bool {
    let matches = |wanted: &str| match wanted.strip_suffix('*') {
        Some(start) => event != DEPLOY_LIVE && event.starts_with(start),
        None => event == wanted,
    };
    events.as_array().is_some_and(|all| all.iter().filter_map(Value::as_str).any(matches))
}

/// Saves the job for one message to one target, and returns its ID.
pub async fn enqueue(tx: &WriteTx, payload: Payload, run_at_ms: i64) -> Result<String> {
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
    queue::enqueue(tx, job).await
}

/// Sends a test message to one target, whatever events it wants.
#[derive(Serialize, Deserialize)]
pub struct TestNotificationTarget {
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct TestSent {
    pub id: String,
    pub job_id: String,
}

register_action!(TestNotificationTarget);

#[async_trait]
impl Action for TestNotificationTarget {
    const NAME: &'static str = "notifications.test";
    const PERMISSION: &'static str = "notifications.update";
    const RISK: Risk = Risk::Safe;
    type Output = TestSent;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let name = find(tx, &self.id).await?.name;
        Ok(Change { after: json!({ "test_sent_to": name }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(TestSent, Undo)> {
        let now = cx.clock.now_ms();
        let notice = Notice {
            event: "test".to_owned(),
            level: Level::Info,
            title: "Test message from Podnest".to_owned(),
            text: "Messages for this team arrive here.".to_owned(),
            facts: Vec::new(),
            url: None,
            at_ms: now,
        };
        let payload = Payload { once: true, ..Payload::new(&self.id, &notice)? };
        let job_id = enqueue(tx, payload, now).await?;
        let undo = Undo::Impossible { reason: "A sent message cannot be taken back.".to_owned() };
        Ok((TestSent { id: self.id.clone(), job_id }, undo))
    }
}
