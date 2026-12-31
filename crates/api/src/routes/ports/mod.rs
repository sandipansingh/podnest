//! Ports of the server that lead to an app.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        ports::{self, AppPort, SetPorts, WantedPort},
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
    Routes::new().read(routes!(read)).change::<SetPorts>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PortsOfApp {
    pub ports: Vec<AppPort>,
    /// Why the app runs without them, such as a port that another program has. Podnest tries again
    /// every minute
    pub problem: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedPorts {
    /// All ports that the app has from now on. An empty list closes them
    pub ports: Vec<WantedPort>,
}

/// The ports of the server that lead to an app
#[utoipa::path(get, path = "/services/{id}/ports", operation_id = "read_ports",
    params(("id" = String, Path)), responses((status = 200, body = PortsOfApp)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PortsOfApp> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let problem = ports::problem(db, &id).await?;
    Ok(Json(PortsOfApp { ports: ports::of(db, &id).await?, problem }))
}

/// Open ports of the server for an app that is not a website, or close them. It restarts at once
#[utoipa::path(put, path = "/services/{id}/ports", operation_id = "set_ports",
    params(("id" = String, Path)), request_body = WantedPorts,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<WantedPorts>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetPorts { service_id: id, ports: new.ports }).await
}
