//! The servers that run an app.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        deploys::is_stopped,
        services::Found,
        spread::{self, Spread},
    },
};
use podnest_db::{
    entities::servers,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct ServiceServers {
    /// The app's own server first. It receives all visitors and shares them with the others
    pub items: Vec<ServiceServer>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServiceServer {
    pub server_id: String,
    pub name: String,
    /// Whether it is the app's own server
    pub own: bool,
    /// `starting`, `running`, `away`, `failed`, or `stopped` if a person stopped the app. Empty for
    /// the app's own server
    pub state: Option<&'static str>,
    /// Why this copy gets no visitors
    pub problem: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct EditServiceServers {
    /// The servers that run a copy, besides the app's own. An empty list means only its own
    pub server_ids: Vec<String>,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<Spread>(routes!(change))
}

/// The servers that run an app
#[utoipa::path(get, path = "/services/{id}/servers", operation_id = "list_service_servers",
    params(("id" = String, Path)), responses((status = 200, body = ServiceServers)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ServiceServers> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let copies = spread::copies_of(db, &id).await?;
    let mut states = spread::states(db, &id).await?;
    let stopped = is_stopped(db, &id).await?;
    if stopped {
        states.clear();
    }
    let own = found.service.server_id;
    let ids = || std::iter::once(&own).chain(&copies);
    let rows = servers::Entity::find().filter(servers::Column::Id.is_in(ids())).all(db).await?;
    let mut names: HashMap<String, String> =
        rows.into_iter().map(|server| (server.id, server.name)).collect();
    let items = ids()
        .map(|server_id| {
            let own = *server_id == own;
            let seen = states.remove(server_id);
            ServiceServer {
                server_id: server_id.clone(),
                name: names.remove(server_id).unwrap_or_default(),
                own,
                state: (!own).then(|| match seen.as_ref().map(|seen| seen.state) {
                    None if stopped => "stopped",
                    None => "starting",
                    Some(spread::State::Running) => "running",
                    Some(spread::State::Away) => "away",
                    Some(spread::State::Failed) => "failed",
                }),
                problem: seen.and_then(|seen| seen.problem),
            }
        })
        .collect();
    Ok(Json(ServiceServers { items }))
}

/// Choose the servers that run an app
#[utoipa::path(put, path = "/services/{id}/servers", operation_id = "change_service_servers",
    params(("id" = String, Path)), request_body = EditServiceServers,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<EditServiceServers>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, Spread::new(id, new.server_ids)).await
}
