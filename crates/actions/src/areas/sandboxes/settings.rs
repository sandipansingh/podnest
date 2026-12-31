//! Whether there may be sandboxes, and how many. For the whole install.

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, instance_team, register_action};

const KEY: &str = "sandboxes";
const MOST_IMAGES: usize = 20;
const MOST_AT_ONCE: u64 = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxRules {
    pub enabled: bool,
    /// Where they run. A server without anything else on it is the safest.
    pub server_id: String,
    /// Refuse to start any while the server has no gVisor.
    pub only_gvisor: bool,
    pub per_team: u64,
    /// Of all teams together.
    pub at_once: u64,
    /// Nobody can use another image. The first is used when nobody chooses.
    pub images: Vec<String>,
}

impl Default for SandboxRules {
    fn default() -> Self {
        Self {
            enabled: false,
            server_id: LOCAL_SERVER.to_owned(),
            only_gvisor: false,
            per_team: 3,
            at_once: 5,
            images: ["python:3.13-slim", "node:24-slim", "alpine:3.22"].map(str::to_owned).into(),
        }
    }
}

impl SandboxRules {
    pub async fn read(db: &impl ConnectionTrait) -> Result<Self> {
        let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db).await?;
        Ok(row
            .and_then(|row| row.value)
            .and_then(|value| serde_json::from_value(value.0).ok())
            .unwrap_or_default())
    }

    async fn check(&self, tx: &WriteTx) -> Result<()> {
        let wrong = |field, message: String| Err(Error::invalid(field, message));
        for (field, value) in [("per_team", self.per_team), ("at_once", self.at_once)] {
            if !(1..=MOST_AT_ONCE).contains(&value) {
                return wrong(field, format!("Choose between 1 and {MOST_AT_ONCE}."));
            }
        }
        if self.images.is_empty() || self.images.len() > MOST_IMAGES {
            return wrong("images", format!("Give between 1 and {MOST_IMAGES} images."));
        }
        for image in &self.images {
            let fits = |byte: u8| byte.is_ascii_alphanumeric() || b"._-/:@".contains(&byte);
            if image.is_empty() || image.len() > 255 || !image.bytes().all(fits) {
                return wrong("images", format!("\"{image}\" is not the name of an image."));
            }
        }
        if !self.has_server(tx).await? {
            let message = "Choose a server that all teams use, or one of your own team.";
            return wrong("server_id", message.to_owned());
        }
        Ok(())
    }

    /// Whether its server is there and in the hands of the owner of the install. Another team could
    /// look into the sandboxes on its own server, and would get everybody's unchecked code there.
    pub(super) async fn has_server(&self, tx: &WriteTx) -> Result<bool> {
        let Some(server) = servers::Entity::find_by_id(&self.server_id).one(&**tx).await? else {
            return Ok(false);
        };
        Ok(match server.team_id {
            Some(team) => team == instance_team(&**tx).await?,
            None => true,
        })
    }
}

/// Only for the owner of the install.
#[derive(Serialize, Deserialize)]
pub struct ChangeSandboxRules {
    pub rules: SandboxRules,
}

register_action!(ChangeSandboxRules);

#[async_trait]
impl Action for ChangeSandboxRules {
    const NAME: &'static str = "sandboxes.change_rules";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: instance_team(&**tx).await?,
            project_id: None,
            environment_id: None,
            kind: "setting",
            id: Some(KEY.to_owned()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.rules.check(tx).await?;
        let mut warnings = Vec::new();
        if self.rules.enabled && !self.rules.only_gvisor {
            warnings.push(
                "Without gVisor, a sandbox is an ordinary container and shares the kernel of its \
                 server. Code that knows a hole in the kernel can take over that server."
                    .to_owned(),
            );
        }
        let before = json!(SandboxRules::read(&**tx).await?);
        Ok(Change { before, after: json!(self.rules), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let before = SandboxRules::read(&**tx).await?;
        if !self.rules.enabled {
            super::end(tx, None, "Sandboxes were turned off.").await?;
        }
        let row = settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(KEY.to_owned()),
            value: Set(Some(Json(json!(self.rules)))),
            ..Default::default()
        };
        settings::Entity::insert(row)
            .on_conflict(
                OnConflict::column(settings::Column::Key)
                    .update_column(settings::Column::Value)
                    .to_owned(),
            )
            .exec_without_returning(&**tx)
            .await?;
        for server_id in BTreeSet::from([&before.server_id, &self.rules.server_id]) {
            // A job needs a server that exists.
            if servers::Entity::find_by_id(server_id).one(&**tx).await?.is_some() {
                super::save_job(tx, cx, server_id, super::TIDY, "", None).await?;
            }
        }
        let args = json!({ "rules": before });
        Ok(((), Undo::Run { action: Self::NAME, args, expects: json!(self.rules) }))
    }
}
