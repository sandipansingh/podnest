//! GitHub Actions jobs on own servers. Only for the Owner of the first team.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::ci_runners::{self, ChangeCiRunner, CiRunnerSetup, PERMISSION, State as Found},
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .change::<ChangeCiRunner>(routes!(create))
        .change::<ChangeCiRunner>(routes!(update))
        .change::<ChangeCiRunner>(routes!(delete))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CiRunner {
    pub id: String,
    #[serde(flatten)]
    pub setup: CiRunnerSetup,
    /// How many containers there are now, also those that still wait for their job.
    pub running: u32,
    /// Why no job can start, for people.
    pub problem: Option<String>,
}

/// Runners for GitHub Actions jobs
#[utoipa::path(get, path = "/ci-runners", operation_id = "list_ci_runners",
    responses((status = 200, body = Vec<CiRunner>)))]
async fn list(State(state): State<AppState>, caller: Caller) -> Answer<Vec<CiRunner>> {
    let db = state.cx.db.read();
    caller.require(PERMISSION, &ci_runners::target(db, None).await?)?;
    let mut all = Vec::new();
    for (id, setup) in ci_runners::all(db).await? {
        let Found { running, problem, .. } = ci_runners::state(db, &id).await?.unwrap_or_default();
        all.push(CiRunner { id, setup, running, problem });
    }
    Ok(Json(all))
}

/// Run the GitHub Actions jobs of a repository on an own server
#[utoipa::path(post, path = "/ci-runners", operation_id = "create_ci_runner",
    request_body = CiRunnerSetup, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(setup): Body<CiRunnerSetup>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeCiRunner::create(setup)).await
}

/// Change a runner. Jobs that run now go on as they are
#[utoipa::path(put, path = "/ci-runners/{id}", operation_id = "update_ci_runner",
    params(("id" = String, Path)), request_body = CiRunnerSetup,
    responses((status = 200, body = Changed<Id>)))]
async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(setup): Body<CiRunnerSetup>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeCiRunner::update(id, setup)).await
}

/// Delete a runner. Its jobs that run now are stopped
#[utoipa::path(delete, path = "/ci-runners/{id}", operation_id = "delete_ci_runner",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeCiRunner::delete(id)).await
}
