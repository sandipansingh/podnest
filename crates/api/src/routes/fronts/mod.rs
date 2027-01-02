//! Which server receives the visitors of another one.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::fronts::{self, SetFront, cannot_be_front},
    instance_team,
};
use podnest_core::Error;
use podnest_db::{
    entities::servers,
    sea_orm::{EntityTrait, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetFront>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerFront {
    /// The server that receives the visitors of this one. Empty if it does that itself
    pub through: Option<NamedServer>,
    /// The servers whose visitors come through this one
    pub behind: Vec<NamedServer>,
    /// The servers that could receive its visitors
    pub possible: Vec<NamedServer>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct NamedServer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct EditServerFront {
    /// The ID of the server that receives the visitors. `null` lets this one receive them itself
    pub through: Option<String>,
}

/// Which server receives the visitors of this one
#[utoipa::path(get, path = "/servers/{id}/front", operation_id = "read_server_front",
    params(("id" = String, Path)), responses((status = 200, body = ServerFront)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ServerFront> {
    let db = state.cx.db.read();
    let servers = servers::Entity::find().order_by_asc(servers::Column::Name).all(db).await?;
    let server = servers.iter().find(|server| server.id == id);
    let server = server.ok_or_else(|| Error::not_found("server"))?;
    let team_id = match &server.team_id {
        Some(team_id) => team_id.clone(),
        None => instance_team(db).await?,
    };
    let target = Target {
        team_id,
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(server.id.clone()),
    };
    caller.require("servers.read", &target)?;
    let all = fronts::all(db).await?;
    let named = |one: &servers::Model| NamedServer { id: one.id.clone(), name: one.name.clone() };
    // One of another team is not named.
    let same_team = |one: &&servers::Model| one.team_id.is_none() || one.team_id == server.team_id;
    let through = all.get(&id).and_then(|front| servers.iter().find(|one| one.id == *front));
    let behind = servers.iter().filter(|one| all.get(&one.id) == Some(&id)).filter(same_team);
    let possible =
        servers.iter().filter(same_team).filter(|one| cannot_be_front(&all, server, one).is_none());
    Ok(Json(ServerFront {
        through: through.map(named),
        behind: behind.map(named).collect(),
        possible: possible.map(named).collect(),
    }))
}

/// Choose which server receives the visitors of this one
#[utoipa::path(put, path = "/servers/{id}/front", operation_id = "change_server_front",
    params(("id" = String, Path)), request_body = EditServerFront,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<EditServerFront>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetFront { server_id: id, through: new.through }).await
}
