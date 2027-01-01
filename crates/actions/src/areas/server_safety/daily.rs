//! A look at a server every day, so that somebody hears about security updates and restarts that
//! wait. It is off until a person switches it on for a server.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{alerts, settings},
    kinds::AlertState,
    queue,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    OWN_SERVER, PERMISSION, Report, known, look_job, more_on_own_server, read_value, save_value,
    target,
};
use crate::{Action, Change, Cx, Feature, LOCAL_SERVER, Ref, Risk, Target, Undo, register_action};

/// Security updates have waited for a while.
pub const UPDATES_WAIT: &str = "server.updates_wait";
/// An update counts only after a restart.
pub const RESTART_WAITS: &str = "server.restart_waits";

/// Where it is in `settings`, followed by the ID of the server. Missing while it is off.
const DAILY: &str = "server_safety_daily:";

fn key(server_id: &str) -> String {
    format!("{DAILY}{server_id}")
}

/// What is remembered about a server with a daily look.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Daily {
    pub ordered_at: i64,
    /// The security updates that wait, and since when Podnest knows of each.
    #[serde(default)]
    pub waiting: BTreeMap<String, i64>,
}

impl Daily {
    /// Takes over what a report says. What is installed is forgotten. A newer version of a program
    /// that was never updated does not start its time again.
    pub fn take(&mut self, report: &Report) {
        if !report.updates.known {
            return;
        }
        let security = report.updates.waiting.iter().filter(|update| update.security);
        self.waiting = security
            .map(|update| {
                let id = format!("{} {}", update.name, update.from);
                let since = self.waiting.get(&id).copied().unwrap_or(report.at);
                (id, since)
            })
            .collect();
    }

    /// The names of the programs that have waited since this time or longer.
    pub fn since(&self, ms: i64) -> Vec<&str> {
        let old = self.waiting.iter().filter(|(_, since)| **since <= ms);
        old.map(|(id, _)| id.split(' ').next().unwrap_or_default()).collect()
    }
}

/// Empty while it is off.
pub async fn daily(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<Daily>> {
    read_value(db, key(server_id)).await
}

/// The servers with a daily look, by their ID.
pub async fn all_daily(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Daily>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(DAILY));
    let rows = rows.all(db).await?.into_iter().filter_map(|row| {
        let id = row.key.strip_prefix(DAILY)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    });
    Ok(rows.collect())
}

/// For `engine`, after a look.
pub async fn save_daily(tx: &WriteTx, server_id: &str, daily: &Daily) -> Result<()> {
    save_value(tx, key(server_id), daily).await
}

/// Orders the look of today. It also asks for new versions.
pub async fn order_daily(tx: &WriteTx, server_id: &str, daily: Daily, now: i64) -> Result<()> {
    save_daily(tx, server_id, &Daily { ordered_at: now, ..daily }).await?;
    queue::enqueue(tx, look_job(server_id, true, now)).await?;
    Ok(())
}

/// Switches it off, or forgets a server that is gone. Nobody would find out when the trouble is
/// over, so its alerts end too.
pub async fn forget_daily(tx: &WriteTx, server_id: &str, now: i64) -> Result<()> {
    let row = settings::Column::Key.eq(key(server_id));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    alerts::Entity::update_many()
        .set(alerts::ActiveModel {
            state: Set(AlertState::Closed),
            closed_at: Set(Some(now)),
            ..Default::default()
        })
        .filter(alerts::Column::ServerId.eq(server_id))
        .filter(alerts::Column::Rule.is_in([UPDATES_WAIT, RESTART_WAITS]))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// Switches the daily look at a server on or off.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetDailyLook {
    pub server_id: String,
    pub on: bool,
}

register_action!(SetDailyLook);

#[async_trait]
impl Action for SetDailyLook {
    const NAME: &'static str = "server_safety.daily_look";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    /// An AI alone neither starts containers with full rights every day, nor takes a warning away.
    fn risk(&self) -> Risk {
        if self.on && self.server_id != LOCAL_SERVER { Self::RISK } else { Risk::Risky }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(more_on_own_server(&self.server_id, self.target(tx).await?))
    }

    async fn needs_feature(&self, _tx: &WriteTx) -> Result<Vec<Feature>> {
        Ok(if self.on { vec![Feature::SystemUpdates] } else { Vec::new() })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = Vec::new();
        if self.on {
            let report = known(tx, &self.server_id).await?;
            // Without systemd the server cannot be asked, and every look would fail.
            if !(report.can_update && report.can_change) {
                return Err(Error::conflict("This works only on Ubuntu and Debian with systemd."));
            }
            warnings.push(
                "Once a day, Podnest asks the server which updates there are. You get a message when \
                 security updates have waited for 3 days, or when the server needs a restart. \
                 Nothing is installed."
                    .to_owned(),
            );
            if self.server_id == LOCAL_SERVER {
                warnings.push(format!("{OWN_SERVER} From now on, this happens every day."));
            }
        }
        let before = daily(&**tx, &self.server_id).await?.is_some();
        let [before, after] = [before, self.on].map(|on| json!({ "daily_look": on }));
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = daily(&**tx, &self.server_id).await?.is_some();
        let now = cx.clock.now_ms();
        match (before, self.on) {
            (false, true) => order_daily(tx, &self.server_id, Daily::default(), now).await?,
            (_, false) => forget_daily(tx, &self.server_id, now).await?,
            (true, true) => {}
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "server_id": self.server_id, "on": before }),
            expects: json!({ "daily_look": self.on }),
        };
        Ok((Ref { id: self.server_id.clone() }, undo))
    }
}
