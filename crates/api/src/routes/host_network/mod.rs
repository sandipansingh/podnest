//! Apps in the server's own network (host network).

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        host_network::{self, ChangeHostNetwork},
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
    Routes::new().read(routes!(read)).change::<ChangeHostNetwork>(routes!(change))
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostNetwork {
    /// Whether new versions of the app run in the server's own network.
    pub on: bool,
}

/// Whether an app uses the server's own network
#[utoipa::path(get, path = "/services/{id}/host-network", operation_id = "read_host_network",
    params(("id" = String, Path)), responses((status = 200, body = HostNetwork)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<HostNetwork> {
    let db = state.cx.db.read();
    let app = Found::find_active(db, &id).await?;
    caller.require("services.read", &app.target())?;
    Ok(Json(HostNetwork { on: host_network::is_on(db, &id).await? }))
}

/// Let an app use the server's own network, or take it away
///
/// To switch it on, you also need the permission `servers.host_network` of the first team. The app
/// then reaches everything that the server itself can reach.
#[utoipa::path(put, path = "/services/{id}/host-network", operation_id = "change_host_network",
    params(("id" = String, Path)), request_body = HostNetwork,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(wanted): Body<HostNetwork>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeHostNetwork { service_id, on: wanted.on }).await
}
