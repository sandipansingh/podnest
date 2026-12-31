//! Graphics cards of servers, and the apps that use them.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        gpu::{self, ChangeGpus, GpuCard, LookForGpus},
        services::Found,
    },
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(of_server))
        .change::<LookForGpus>(routes!(look))
        .read(routes!(of_app))
        .change::<ChangeGpus>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GpusOfServer {
    /// When Podnest last looked, in milliseconds. Empty if it never did.
    pub looked_at: Option<i64>,
    /// The version of NVIDIA's driver.
    pub driver: Option<String>,
    /// What is missing before an app can use a card. Podnest does not install it.
    pub problem: Option<String>,
    pub cards: Vec<UsedCard>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UsedCard {
    #[serde(flatten)]
    pub card: GpuCard,
    /// Those that you may see. They share the card and its memory.
    pub apps: Vec<GpuUser>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GpuUser {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GpusOfApp {
    /// How many it asks for.
    pub count: u32,
    /// The ones it got at its last start.
    pub cards: Vec<GpuCard>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedGpus {
    /// 0 takes them away.
    pub count: u32,
}

/// The graphics cards of a server, and which app uses which
#[utoipa::path(get, path = "/servers/{id}/gpus", operation_id = "read_server_gpus",
    params(("id" = String, Path)), responses((status = 200, body = GpusOfServer)))]
async fn of_server(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<GpusOfServer> {
    let db = state.cx.db.read();
    caller.require("servers.read", &gpu::server_target(db, &id).await?)?;
    let found = gpu::found(db, &id).await?;
    let looked_at = found.as_ref().map(|found| found.looked_at);
    let found = found.unwrap_or_default();
    let users = gpu::users(db, &id).await?;
    let mut cards = Vec::new();
    for card in found.cards {
        let mut apps = Vec::new();
        for service in card.id.as_ref().and_then(|id| users.get(id)).into_iter().flatten() {
            let target = Found::find(db, &service.id).await?.target();
            if caller.access.allows("services.read", &target) {
                apps.push(GpuUser { id: service.id.clone(), name: service.name.clone() });
            }
        }
        cards.push(UsedCard { card, apps });
    }
    let (driver, problem) = (found.driver, found.problem);
    Ok(Json(GpusOfServer { looked_at, driver, problem, cards }))
}

/// Look which graphics cards a server has. Read them a few seconds later
#[utoipa::path(post, path = "/servers/{id}/gpus/look", operation_id = "look_for_server_gpus",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn look(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, LookForGpus { server_id }).await
}

/// The graphics cards of an app
#[utoipa::path(get, path = "/services/{id}/gpus", operation_id = "read_service_gpus",
    params(("id" = String, Path)), responses((status = 200, body = GpusOfApp)))]
async fn of_app(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<GpusOfApp> {
    let db = state.cx.db.read();
    let app = Found::find_active(db, &id).await?;
    caller.require("services.read", &app.target())?;
    let count = gpu::wanted(db, &id).await?;
    let mut cards = Vec::new();
    if let Some(chosen) = gpu::chosen(db, &id).await? {
        let known = gpu::found(db, &chosen.server_id).await?.unwrap_or_default().cards;
        let mine = |card: &GpuCard| card.id.as_ref().is_some_and(|id| chosen.cards.contains(id));
        cards.extend(known.into_iter().filter(mine));
    }
    Ok(Json(GpusOfApp { count, cards }))
}

/// Say how many graphics cards an app needs, from its next deploy on
#[utoipa::path(put, path = "/services/{id}/gpus", operation_id = "change_service_gpus",
    params(("id" = String, Path)), request_body = WantedGpus,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(wanted): Body<WantedGpus>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeGpus { service_id, count: wanted.count }).await
}
