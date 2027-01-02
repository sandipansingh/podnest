//! Settings of the whole install.

mod logo;

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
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

use crate::{Action, Change, Cx, Entry, Risk, Target, Undo, instance_team, register_action};

pub use logo::Logo;

/// The settings that can be changed, with what each one must be.
const KNOWN: &[(&str, Kind)] = &[
    // Whether Podnest asks Cloudflare for the server's address after a restart of the server, to
    // warn when it changed. On when missing.
    ("address.look", Kind::Switch),
    // Own colors in the dashboard, such as `{ "button": "#ff5500" }`.
    ("colors", Kind::Colors),
    // Whether a deploy stops if its image has a critical hole that a newer version closes. Off when
    // missing.
    ("images.block_risky", Kind::Switch),
    // Own logo in the dashboard and on the sign-in page.
    ("logo", Kind::Logo),
    // The risky actions an AI may do without approval. Each action says itself whether it can be
    // on this list. Whoever shows it should say that a deleted database is gone after 7 days.
    ("mcp.allowed_actions", Kind::AiActions),
    // Whether AI apps that run elsewhere can sign in and use the address /mcp. Off when missing.
    ("mcp.by_address", Kind::Switch),
    // Whether the /metrics page for Prometheus answers. Off when missing.
    ("metrics.enabled", Kind::Switch),
    // Whether usage of servers and services is measured. Off when missing.
    ("monitoring.enabled", Kind::Switch),
    // Shown instead of "Podnest" in the dashboard and on the sign-in page.
    ("name", Kind::Name),
    // Whether Podnest updates itself once a day. Off when missing.
    ("updates.automatic", Kind::Switch),
    // Whether Podnest asks once a day which version is the newest, and tells. Off when missing.
    ("updates.look", Kind::Switch),
];

/// The names from `dashboard/design/tokens.css` that can have an own color. The background and the
/// status colors stay as they are, so that every status can still be read.
const COLORS: &[&str] = &["button", "button_text", "focus"];

#[derive(Clone, Copy)]
enum Kind {
    AiActions,
    Colors,
    Logo,
    Name,
    Switch,
}

impl Kind {
    /// The value as it is saved.
    fn check(self, name: &str, value: &Value) -> Result<Value> {
        let wrong = |message: String| Err(Error::invalid(name, message));
        let fits = match self {
            Self::AiActions => {
                let Some(names) = value.as_array() else {
                    return wrong(format!("The setting {name} must be a list of actions."));
                };
                let possible: Vec<_> = inventory::iter::<Entry>()
                    .filter(|entry| entry.ai_may_be_allowed)
                    .map(|entry| entry.name)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                for action in names {
                    if !action.as_str().is_some_and(|action| possible.contains(&action)) {
                        return wrong(format!(
                            "{action} cannot be allowed for an AI. Possible are: {}.",
                            possible.join(", ")
                        ));
                    }
                }
                true
            }
            Self::Colors => {
                let Some(colors) = value.as_object() else {
                    return wrong(format!("The setting {name} must hold names and colors."));
                };
                for (color, value) in colors {
                    if !COLORS.contains(&color.as_str()) {
                        return wrong(format!("There is no color {color} to change."));
                    }
                    // Nothing else may get into the page's styles.
                    if !value.as_str().is_some_and(is_hex_color) {
                        return wrong(format!("The color {color} must look like #1f2937."));
                    }
                }
                true
            }
            Self::Logo => value.as_str().map(Logo::parse).transpose()?.is_some(),
            Self::Name => match value.as_str() {
                Some(text) => return Ok(clean_name(text)?.into()),
                None => false,
            },
            Self::Switch => value.is_boolean(),
        };
        if fits {
            Ok(value.clone())
        } else {
            wrong(format!("The setting {name} has a wrong value."))
        }
    }
}

fn is_hex_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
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
        let after = describe(&self.checked()?);
        Ok(Change { before: describe(&self.before(tx).await?), after, warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let values = self.checked()?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "values": self.before(tx).await? }),
            expects: describe(&values),
        };
        for (name, value) in values {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(name),
                value: Set((!value.is_null()).then_some(Json(value))),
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
    /// The new values as they are saved. `null` stays `null`.
    fn checked(&self) -> Result<BTreeMap<String, Value>> {
        let check = |(name, value): (&String, &Value)| {
            let known = KNOWN.iter().find(|(known, _)| known == name);
            let Some((_, kind)) = known else {
                return Err(Error::invalid(name, format!("There is no setting {name}.")));
            };
            let value = if value.is_null() { Value::Null } else { kind.check(name, value)? };
            Ok((name.clone(), value))
        };
        self.values.iter().map(check).collect()
    }

    async fn before(&self, tx: &WriteTx) -> Result<BTreeMap<String, Value>> {
        let current = read(&**tx).await?;
        let of = |name: &String| (name.clone(), current.get(name).cloned().unwrap_or_default());
        Ok(self.values.keys().map(of).collect())
    }
}

/// The values as people see them before and after a change.
fn describe(values: &BTreeMap<String, Value>) -> Value {
    let describe = |(name, value): (&String, &Value)| {
        let logo =
            value.as_str().filter(|_| name == "logo").and_then(|text| Logo::parse(text).ok());
        (name.clone(), logo.map_or_else(|| value.clone(), |logo| logo.describe()))
    };
    values.iter().map(describe).collect()
}
