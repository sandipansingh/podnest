//! Compose projects on a Docker Swarm.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        compose::{PartNow, PartState, StackSettings},
        services::Found,
        swarm::{READY, SetSwarm, placed},
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::servers,
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetSwarm>(routes!(set))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Swarm {
    /// `false` while this version of Podnest cannot run projects on a Docker Swarm
    pub available: bool,
    /// What the next deploy does
    pub on: bool,
    /// The servers it is on now. Empty if it is not on a Docker Swarm
    pub servers: Vec<SwarmServer>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SwarmServer {
    pub id: String,
    pub name: String,
    /// `false` if the server does not say what runs there
    pub answers: bool,
    pub copies: Vec<SwarmCopy>,
}

/// One container of a project
#[derive(Debug, Serialize, ToSchema)]
pub struct SwarmCopy {
    /// The name in the Compose file
    pub service: String,
    pub state: PartState,
    pub exit_code: Option<i64>,
}

impl From<PartNow> for SwarmCopy {
    fn from(part: PartNow) -> Self {
        Self { service: part.name, state: part.state, exit_code: part.exit_code }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditSwarm {
    pub on: bool,
}

/// Whether a Compose project runs on a Docker Swarm, and where its copies are
#[utoipa::path(get, path = "/services/{id}/swarm", operation_id = "read_swarm",
    params(("id" = String, Path)), responses((status = 200, body = Swarm)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Swarm> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    if found.service.kind != ServiceKind::Compose {
        return Err(Error::not_found("service").into());
    }
    let on = StackSettings::read(&found.service.settings.0)?.swarm;
    let ids = placed(db, &id).await?.map(|placed| placed.servers).unwrap_or_default();
    let mut servers = Vec::new();
    if !ids.is_empty() {
        let mut now = state.engine.swarm(&ids, &id).await.unwrap_or_else(|error| {
            tracing::warn!("the state of {id} is not known: {error}");
            Vec::new()
        });
        let rows = servers::Entity::find()
            .filter(servers::Column::Id.is_in(ids))
            .order_by_asc(servers::Column::Name)
            .all(db)
            .await
            .map_err(Error::from)?;
        for row in rows {
            let parts = now.iter_mut().find(|one| one.server_id == row.id);
            let parts = parts.and_then(|one| one.parts.take());
            servers.push(SwarmServer {
                id: row.id,
                name: row.name,
                answers: parts.is_some(),
                copies: parts.unwrap_or_default().into_iter().map(Into::into).collect(),
            });
        }
    }
    Ok(Json(Swarm { available: READY, on, servers }))
}

/// Run a Compose project on the Docker Swarm of its server, or only on its server
///
/// The next deploy does it. Podnest uses a Swarm that exists, and never makes one.
#[utoipa::path(put, path = "/services/{id}/swarm", operation_id = "set_swarm",
    params(("id" = String, Path)), request_body = EditSwarm,
    responses((status = 200, body = Changed<Id>)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditSwarm>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetSwarm { service_id: id, on: edit.on }).await
}
