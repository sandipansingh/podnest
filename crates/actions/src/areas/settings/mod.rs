//! Settings of the whole install.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Risk, Target, Undo, instance_team, register_action};

/// The settings that can be changed, with what each one must be.
const KNOWN: &[(&str, Kind)] = &[
    // The risky actions an AI may do without approval.
    ("mcp.allowed_actions", Kind::Texts),
    // Whether the /metrics page for Prometheus answers. Off when missing.
    ("metrics.enabled", Kind::Switch),
    // Whether usage of servers and services is measured. Off when missing.
    ("monitoring.enabled", Kind::Switch),
    // Shown at the top of the dashboard.
    ("name", Kind::Text),
];

#[derive(Clone, Copy)]
enum Kind {
    Switch,
    Text,
    Texts,
}

/// All settings that were changed at least once.
pub async fn read(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Value>> {
    let names = KNOWN.iter().map(|(name, _)| *name);
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(names)).all(db).await?;
    Ok(rows.into_iter().filter_map(|row| Some((row.key, row.value?.0))).collect())
}

/// Changes some settings. `null` puts one back to its default.
#[derive(Serialize, Deserialize)]
pub struct ChangeSettings {
    pub values: BTreeMap<String, Value>,
}

register_action!(ChangeSettings);

#[async_trait]
impl Action for ChangeSettings {
    const NAME: &'static str = "settings.change";
    const PERMISSION: &'static str = "settings.update";
    // `mcp.allowed_actions` decides what an AI may do, so an AI must never change it by itself.
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            // Settings are for the whole install, so only the first team's Owner may change them.
            team_id: instance_team(&**tx).await?,
            project_id: None,
            environment_id: None,
            kind: "setting",
            id: None,
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        for (name, value) in &self.values {
            let kind = KNOWN.iter().find(|(known, _)| known == name).map(|(_, kind)| kind);
            let texts = |value: &Value| {
                value.as_array().is_some_and(|items| items.iter().all(Value::is_string))
            };
            let fits = match kind {
                None => return Err(Error::invalid(name, format!("There is no setting {name}."))),
                Some(_) if value.is_null() => true,
                Some(Kind::Switch) => value.is_boolean(),
                Some(Kind::Text) => value.is_string(),
                Some(Kind::Texts) => texts(value),
            };
            if !fits {
                return Err(Error::invalid(name, format!("The setting {name} has a wrong value.")));
            }
        }
        let before = self.before(tx).await?;
        Ok(Change { before, after: json!(self.values), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "values": self.before(tx).await? }),
            expects: json!(self.values),
        };
        for (name, value) in &self.values {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(name.clone()),
                value: Set((!value.is_null()).then(|| Json(value.clone()))),
                ..Default::default()
            })
            .on_conflict(
                OnConflict::column(settings::Column::Key)
                    .update_column(settings::Column::Value)
                    .to_owned(),
            )
            .exec_without_returning(&**tx)
            .await?;
        }
        Ok(((), undo))
    }
}

impl ChangeSettings {
    async fn before(&self, tx: &WriteTx) -> Result<Value> {
        let current = read(&**tx).await?;
        let of = |name: &String| (name.clone(), current.get(name).cloned().unwrap_or_default());
        Ok(self.values.keys().map(of).collect())
    }
}
