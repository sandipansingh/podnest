//! Which apps sleep first when their server runs out of memory.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    importance::{ImportanceState, Place, SetImportance, of},
    services::Found,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetImportance>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppImportance {
    /// When the app sleeps if its server runs out of memory. Empty means that it stays on
    pub place: Option<Place>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditAppImportance {
    /// Empty keeps the app on
    pub place: Option<Place>,
}

/// Whether an app sleeps when its server runs out of memory
#[utoipa::path(get, path = "/services/{id}/importance", operation_id = "read_app_importance",
    params(("id" = String, Path)), responses((status = 200, body = AppImportance)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<AppImportance> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    Ok(Json(AppImportance { place: of(db, &id).await?.map(|choice| choice.place) }))
}

/// Let an app sleep when its server runs out of memory, or keep it on
///
/// The next visitor wakes it up. Without this, no app ever sleeps because of memory. An app that
/// cannot sleep while nobody visits it cannot do this either.
#[utoipa::path(put, path = "/services/{id}/importance", operation_id = "set_app_importance",
    params(("id" = String, Path)), request_body = EditAppImportance,
    responses((status = 200, body = Changed<AppImportance>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditAppImportance>,
) -> Result<ChangeAnswer<ImportanceState>, ApiError> {
    caller.change(&state, plan, SetImportance { service_id, place: edit.place }).await
}
