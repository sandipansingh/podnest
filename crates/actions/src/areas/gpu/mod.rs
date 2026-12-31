//! Graphics cards (NVIDIA) for apps.
//!
//! A person says how many cards an app needs. `engine` looks which ones the server has when it
//! starts the app, chooses, and saves what it found here. Nothing runs for servers and apps
//! without a card.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, services, settings},
    kinds::{EnvironmentKind, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, instance_team,
    register_action,
};

/// The name of the job's handler in `engine`. The payload also holds the `server_id`.
pub const LOOK: &str = "gpu.look";
/// More than any server has.
pub const MOST: u32 = 16;

/// Where the number of cards of an app is in `settings`, followed by the ID of the service. It is
/// not in `services.settings`, so that a copy or a preview of an app does not get the cards too.
const WANTED: &str = "gpu:";
/// The same for the cards that `engine` chose.
const CHOSEN: &str = "gpu_cards:";
/// What `engine` found on a server, followed by its ID.
const SERVER: &str = "gpu_server:";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GpuCard {
    /// NVIDIA's own name for this one card, such as `GPU-18a3e86f-…`. Empty without a driver.
    pub id: Option<String>,
    /// Such as `NVIDIA GeForce RTX 3090`.
    pub name: String,
    /// The place in the server where it is plugged in.
    pub bus: String,
}

/// What `engine` found on a server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ServerGpus {
    pub cards: Vec<GpuCard>,
    /// The version of NVIDIA's driver.
    pub driver: Option<String>,
    /// What is missing before an app can use a card, for people. Podnest does not install it.
    pub problem: Option<String>,
    /// When `engine` looked, in milliseconds.
    pub looked_at: i64,
}

/// The cards of an app, chosen by `engine`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub server_id: String,
    pub cards: Vec<String>,
}

/// How many cards an app needs.
pub async fn wanted(db: &impl ConnectionTrait, service_id: &str) -> Result<u32> {
    Ok(get(db, WANTED, service_id).await?.unwrap_or_default())
}

pub async fn chosen(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Chosen>> {
    get(db, CHOSEN, service_id).await
}

pub async fn found(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<ServerGpus>> {
    get(db, SERVER, server_id).await
}

/// Only for `engine`.
pub async fn save_found(tx: &WriteTx, server_id: &str, found: &ServerGpus) -> Result<()> {
    put(tx, SERVER, server_id, Some(found)).await
}

/// Which apps have which card of a server, by the ID of the card. Not those in the bin.
pub async fn users(
    db: &impl ConnectionTrait,
    server_id: &str,
) -> Result<BTreeMap<String, Vec<services::Model>>> {
    let rows = settings::Entity::find()
        .filter(settings::Column::Key.starts_with(CHOSEN))
        .order_by_asc(settings::Column::Key)
        .all(db)
        .await?;
    let mut users: BTreeMap<String, Vec<services::Model>> = BTreeMap::new();
    for row in rows {
        let (Some(id), Some(value)) = (row.key.strip_prefix(CHOSEN), row.value) else { continue };
        let chosen: Chosen = serde_json::from_value(value.0).internal()?;
        if chosen.server_id != server_id {
            continue;
        }
        let service = services::Entity::find_by_id(id)
            .filter(services::Column::DeletedAt.is_null())
            .one(db)
            .await?;
        let Some(service) = service else { continue };
        for card in chosen.cards {
            users.entry(card).or_default().push(service.clone());
        }
    }
    Ok(users)
}

/// Chooses the cards of an app from those of its server, and saves them. Only for `engine`, just
/// before it starts the app. An app keeps its cards while they are there, because its old and its
/// new version run side by side for a moment. Others may share a card, so the least used ones come
/// first.
pub async fn choose(
    tx: &WriteTx,
    service: &services::Model,
    count: u32,
    server: &ServerGpus,
) -> Result<Vec<String>> {
    if count == 0 {
        put(tx, CHOSEN, &service.id, None::<&Chosen>).await?;
        return Ok(Vec::new());
    }
    if let Some(problem) = &server.problem {
        return Err(Error::conflict(format!("This app needs a graphics card. {problem}")));
    }
    let ready: Vec<&String> = server.cards.iter().filter_map(|card| card.id.as_ref()).collect();
    if ready.len() < count as usize {
        return Err(Error::conflict(format!(
            "This app needs {count} graphics cards, but the server has {}.",
            ready.len()
        )));
    }
    let old = chosen(&**tx, &service.id).await?.filter(|old| old.server_id == service.server_id);
    let old = old.map(|old| old.cards).unwrap_or_default();
    let users = users(&**tx, &service.server_id).await?;
    let others = |card: &String| {
        users.get(card).map_or(0, |all| all.iter().filter(|user| user.id != service.id).count())
    };
    let mut cards = ready;
    // Stable, so cards with as many users stay in the server's order.
    cards.sort_by_key(|card| (!old.contains(card), others(card)));
    let cards: Vec<String> = cards.into_iter().take(count as usize).cloned().collect();
    let chosen = Chosen { server_id: service.server_id.clone(), cards: cards.clone() };
    put(tx, CHOSEN, &service.id, Some(&chosen)).await?;
    Ok(cards)
}

async fn get<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    place: &str,
    id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

async fn put<T: Serialize>(tx: &WriteTx, place: &str, id: &str, value: Option<&T>) -> Result<()> {
    let key = format!("{place}{id}");
    let Some(value) = value else {
        let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
        row.exec(&**tx).await?;
        return Ok(());
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(serde_json::to_value(value).internal()?))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn server(db: &impl ConnectionTrait, id: &str) -> Result<servers::Model> {
    let server = servers::Entity::find_by_id(id).one(db).await?;
    server.ok_or_else(|| Error::not_found("server"))
}

/// The team that a server belongs to. One for everybody is the first team's.
async fn owner(db: &impl ConnectionTrait, server: &servers::Model) -> Result<String> {
    match &server.team_id {
        Some(team_id) => Ok(team_id.clone()),
        None => instance_team(db).await,
    }
}

pub async fn server_target(db: &impl ConnectionTrait, id: &str) -> Result<Target> {
    Ok(Target {
        team_id: owner(db, &server(db, id).await?).await?,
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(id.to_owned()),
    })
}

/// A card talks to the server's kernel and keeps no secrets between those who share it, so only
/// the apps of the server's own team may have one. `engine` asks again before each start.
///
/// A preview never gets one, because it can hold a stranger's code.
pub async fn check_app(db: &impl ConnectionTrait, app: &Found) -> Result<()> {
    if app.place.environment.kind == EnvironmentKind::Preview {
        return Err(Error::conflict("A preview cannot use graphics cards."));
    }
    if owner(db, &server(db, &app.service.server_id).await?).await? == app.place.project.team_id {
        return Ok(());
    }
    let message = "Only apps of the team that owns the server can use its graphics cards.";
    Err(Error::conflict(message))
}

/// Says how many cards an app gets. 0 takes them away.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeGpus {
    pub service_id: String,
    pub count: u32,
}

register_action!(ChangeGpus);

#[async_trait]
impl Action for ChangeGpus {
    const NAME: &'static str = "gpu.change";
    const PERMISSION: &'static str = "services.update";
    // The app's code reaches a part of the server itself, and may slow down others on that card.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        if app.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only apps can use graphics cards for now."));
        }
        if self.count > MOST {
            return Err(Error::invalid("count", format!("Choose a number from 0 to {MOST}.")));
        }
        let before = wanted(&**tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        if self.count > 0 {
            check_app(&**tx, &app).await?;
            warnings.push("Apps that share a card also share its memory.".to_owned());
        }
        if before != self.count {
            warnings.push("It counts from the next deploy on.".to_owned());
        }
        Ok(Change {
            before: json!({ "gpus": before }),
            after: json!({ "gpus": self.count }),
            warnings,
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = wanted(&**tx, &self.service_id).await?;
        put(tx, WANTED, &self.service_id, Some(&self.count).filter(|count| **count > 0)).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "count": before }),
            expects: json!({ "gpus": self.count }),
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Lets `engine` look which cards a server has, and what is missing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LookForGpus {
    pub server_id: String,
}

register_action!(LookForGpus);

#[async_trait]
impl Action for LookForGpus {
    const NAME: &'static str = "gpu.look";
    const PERMISSION: &'static str = "servers.update";
    /// It only looks, in containers without rights that are gone a moment later.
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        server_target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = server(&**tx, &self.server_id).await?;
        Ok(Change { after: json!({ "looked": server.name }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let group = format!("{LOOK}:{}", self.server_id);
        queue::cancel_waiting(tx, &group).await?;
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": LOOK, "server_id": self.server_id }),
            server_id: self.server_id.clone(),
            group_key: Some(group),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let reason = "Looking changes nothing that could be taken back.".to_owned();
        Ok((Ref { id: self.server_id.clone() }, Undo::Impossible { reason }))
    }
}
