//! Stopping and starting everything in an environment at once.

use axum::extract::{Path, State};
use podnest_actions::areas::deploys::{StartAll, StopAll, SwitchedAll};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query};

#[derive(Debug, Serialize, ToSchema)]
pub struct SwitchedServices {
    /// The IDs of those that were stopped or started
    pub services: Vec<String>,
}

/// Stop everything in an environment
///
/// Every app, Compose project and one-click service stops and keeps its data. Databases go on. An
/// undo starts only those that this has stopped.
#[utoipa::path(post, path = "/environments/{id}/stop", operation_id = "stop_environment",
    params(("id" = String, Path)), responses((status = 200, body = Changed<SwitchedServices>)))]
pub async fn stop_all(
    State(state): State<AppState>,
    caller: Caller,
    Path(environment_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<SwitchedAll>, ApiError> {
    caller.change(&state, plan, StopAll { environment_id, only: None }).await
}

/// Start everything in an environment that is stopped
#[utoipa::path(post, path = "/environments/{id}/start", operation_id = "start_environment",
    params(("id" = String, Path)), responses((status = 200, body = Changed<SwitchedServices>)))]
pub async fn start_all(
    State(state): State<AppState>,
    caller: Caller,
    Path(environment_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<SwitchedAll>, ApiError> {
    caller.change(&state, plan, StartAll { environment_id, only: None }).await
}
