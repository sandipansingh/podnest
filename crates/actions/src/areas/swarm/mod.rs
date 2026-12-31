//! Compose projects on a Docker Swarm, which spreads them over several servers.
//!
//! It is a setting of the project, so it has the same checks, versions, limits and addresses as any
//! other. `podnest_engine::swarm` runs it. Podnest never makes a Swarm by itself: it uses one that a
//! person made on their servers.

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{compose::StackSettings, services::Found},
    register_action,
};

/// Everything is written, but stays off until it was tried on several servers and reviewed. See
/// docs/swarm.md for what is proven.
pub const READY: bool = false;

/// What `engine` knows about a project on a Swarm is in `settings`, with this and the ID of the
/// service. The row is there as long as anything of the project may be on the Swarm.
const KEY: &str = "swarm:";
/// How many projects can be on a Swarm in one install.
const MOST: u32 = 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    /// The ID that Docker gave the Swarm.
    pub cluster: String,
    /// The project's own server in the Swarm. Whatever keeps data runs there.
    pub own_node: String,
    /// Which address range its containers use on each server.
    pub number: u32,
    /// The servers that are ready for it. Visitors can come through each of them.
    pub servers: Vec<String>,
}

pub async fn placed(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Placed>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    row.one(db).await?.map(|row| read(&row)).transpose()
}

/// All projects that may have something on a Swarm, by the ID of their service.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, Placed)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    let one = |row: &settings::Model| {
        Ok((row.key.strip_prefix(KEY).unwrap_or_default().to_owned(), read(row)?))
    };
    rows.iter().map(one).collect()
}

/// Gives a project its place. One that has a place on the same Swarm keeps its address range.
pub async fn place(tx: &WriteTx, service_id: &str, new: &Placed) -> Result<Placed> {
    let others = all(&**tx).await?;
    let own = others.iter().find(|(id, _)| id == service_id).map(|(_, placed)| placed.number);
    let taken = |number: &u32| others.iter().any(|(_, placed)| placed.number == *number);
    let number = match own {
        Some(number) => number,
        None => (0..MOST)
            .find(|number| !taken(number))
            .ok_or_else(|| Error::conflict("There is no room for another project on a Swarm."))?,
    };
    let placed = Placed { number, ..new.clone() };
    forget(tx, service_id).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(service_id)),
        value: Set(Some(Json(json!(placed)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(placed)
}

/// Only after everything of the project is gone from the Swarm.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    Ok(())
}

fn read(row: &settings::Model) -> Result<Placed> {
    let value = row.value.as_ref().map(|value| value.0.clone()).unwrap_or_default();
    serde_json::from_value(value).map_err(|error| Error::Internal(error.into()))
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

/// Runs a Compose project on the Docker Swarm of its server, or only on its server again. The next
/// deploy does it.
#[derive(Serialize, Deserialize)]
pub struct SetSwarm {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetSwarm);

impl SetSwarm {
    async fn settings(&self, tx: &WriteTx) -> Result<(Found, StackSettings)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if found.service.kind != ServiceKind::Compose {
            return Err(Error::conflict("Only a Compose project can run on a Docker Swarm."));
        }
        let settings = StackSettings::read(&found.service.settings.0)?;
        Ok((found, settings))
    }

    /// Everything but `READY`, so that it can be tested.
    async fn change(&self, tx: &WriteTx) -> Result<Change> {
        let (_, settings) = self.settings(tx).await?;
        if self.on && settings.open_ports {
            return Err(Error::conflict(
                "A project on a Docker Swarm cannot open ports of the server, because Docker \
                 would open them on every server of the Swarm. Switch open_ports off first.",
            ));
        }
        if self.on && !settings.server_folders.is_empty() {
            return Err(Error::conflict(
                "A project on a Docker Swarm cannot use folders of a server. Use volumes instead.",
            ));
        }
        let mut warnings = Vec::new();
        if self.on != settings.swarm {
            warnings.push("The next deploy does it. The project is away for a moment then.".into());
        }
        if self.on {
            warnings.push(
                "What keeps data stays on the project's own server and is away while that server \
                 is. The rest moves to other servers."
                    .into(),
            );
        }
        let (before, after) = (json!({ "swarm": settings.swarm }), json!({ "swarm": self.on }));
        Ok(Change { before, after, warnings })
    }

    async fn save(&self, tx: &WriteTx) -> Result<Undo> {
        let (found, settings) = self.settings(tx).await?;
        let mut new = found.service.settings.0.clone();
        new["swarm"] = json!(self.on);
        let mut row = found.service.into_active_model();
        row.settings = Set(Json(new));
        row.update(&**tx).await?;
        Ok(Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": settings.swarm }),
            expects: json!({ "swarm": self.on }),
        })
    }
}

#[async_trait]
impl Action for SetSwarm {
    const NAME: &'static str = "swarm.set";
    const PERMISSION: &'static str = "services.update";
    // The project is away while it moves, and its containers come to other servers.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        // Off always works.
        if self.on && !READY {
            return Err(Error::NotBuiltYet);
        }
        self.change(tx).await
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        if self.on && !READY {
            return Err(Error::NotBuiltYet);
        }
        Ok((Ref { id: self.service_id.clone() }, self.save(tx).await?))
    }
}
