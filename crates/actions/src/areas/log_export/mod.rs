//! Which connections get a copy of what a service writes to its log. `engine` sends it.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::{ConnectionKind, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        connections::{find_in_team, provider},
        services::Found,
    },
    register_action,
};

/// Each one reads the log again and sends all of it.
pub const MOST_TARGETS: usize = 5;

/// Each service with targets has a row in `settings` with this and its ID. It is not in
/// `services.settings`, because other actions change those and show nobody where logs go.
const KEY: &str = "log_export:";

/// The connections of one service, each with the time since when it gets the lines.
pub type Targets = BTreeMap<String, i64>;

/// The targets of a service, also of deleted connections, which come back if the deletion is
/// undone.
pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Targets> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    row.one(db).await?.map(read).unwrap_or_else(|| Ok(Targets::new()))
}

/// Every service that has targets, by its ID. `engine` asks this.
pub async fn all(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Targets>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?.into_iter();
    rows.filter_map(|row| Some((row.key.strip_prefix(KEY)?.to_owned(), row)))
        .map(|(id, row)| Ok((id, read(row)?)))
        .collect()
}

fn read(row: settings::Model) -> Result<Targets> {
    serde_json::from_value(row.value.unwrap_or_default().0).internal()
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

#[derive(Debug, Serialize)]
pub struct Saved {
    pub connection_ids: Vec<String>,
}

/// Sends the log of a service to these connections from now on, and to no others.
#[derive(Serialize, Deserialize)]
pub struct SetLogTargets {
    pub service_id: String,
    pub connection_ids: BTreeSet<String>,
}

register_action!(SetLogTargets);

#[async_trait]
impl Action for SetLogTargets {
    const NAME: &'static str = "log_export.set";
    const PERMISSION: &'static str = "services.update";
    // Whatever the app writes leaves Podnest, and that can hold data of its visitors.
    const RISK: Risk = Risk::Risky;
    type Output = Saved;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// Otherwise somebody could read a log elsewhere that they may not read here.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let mut needs = vec![("logs.read".to_owned(), found.target())];
        if found.service.kind == ServiceKind::Database {
            needs.push(("databases.update".to_owned(), found.target()));
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if self.connection_ids.len() > MOST_TARGETS {
            let message = format!("A log can go to {MOST_TARGETS} places at most.");
            return Err(Error::invalid("connection_ids", message));
        }
        let before = of(&**tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        for id in &self.connection_ids {
            let row = find_in_team(&**tx, &found.place.project.team_id, id).await?;
            if row.kind != ConnectionKind::Logs {
                let message = format!("{} is not a place for logs.", row.name);
                return Err(Error::invalid("connection_ids", message));
            }
            if !before.contains_key(id) {
                let provider = provider(row.kind, &row.provider);
                warnings.push(format!(
                    "Everything that {} writes to its log is sent to {} ({}) from now on.",
                    found.service.name,
                    row.name,
                    provider.map_or("unknown", |provider| provider.name),
                ));
            }
        }
        Ok(Change {
            before: json!({ "log_targets": before.keys().collect::<Vec<_>>() }),
            after: json!({ "log_targets": self.connection_ids }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Saved, Undo)> {
        let before = of(&**tx, &self.service_id).await?;
        let now = cx.clock.now_ms();
        let since = |id: &String| (id.clone(), before.get(id).copied().unwrap_or(now));
        let targets: Targets = self.connection_ids.iter().map(since).collect();
        let row = settings::Column::Key.eq(key(&self.service_id));
        settings::Entity::delete_many().filter(row).exec(&**tx).await?;
        if !targets.is_empty() {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key(&self.service_id)),
                value: Set(Some(Json(json!(targets)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "service_id": self.service_id,
                "connection_ids": before.keys().collect::<Vec<_>>(),
            }),
            expects: json!({ "log_targets": self.connection_ids }),
        };
        Ok((Saved { connection_ids: self.connection_ids.iter().cloned().collect() }, undo))
    }
}

#[cfg(test)]
mod tests;
