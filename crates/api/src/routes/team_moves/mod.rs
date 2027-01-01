//! Moving a project to another team.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::team_moves::{Look, MoveProject, PrepareMove, look},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<MoveProject>(routes!(change))
        .change::<PrepareMove>(routes!(prepare))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NewTeam {
    /// The team that gets the project
    pub team_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveToTeam {
    /// The team that gets the project
    pub team_id: String,
}

/// What stands in the way of moving a project to another team, and what stays behind
#[utoipa::path(get, path = "/projects/{id}/team-move", operation_id = "read_team_move",
    params(("id" = String, Path), NewTeam), responses((status = 200, body = Look)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(new): Query<NewTeam>,
) -> Answer<Look> {
    let action = MoveProject { project_id: id, team_id: new.team_id };
    Ok(Json(look(&state.cx, &caller.actor, &action).await?))
}

/// Move a project to another team, with everything in it. Its apps go on running
#[utoipa::path(post, path = "/projects/{id}/team-move", operation_id = "move_to_team",
    params(("id" = String, Path)), request_body = MoveToTeam,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<MoveToTeam>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = MoveProject { project_id: id, team_id: new.team_id };
    // It reads large files of earlier versions, which the move itself then skips. Nobody else can
    // change anything during the move, so that has to be short.
    look(&state.cx, &caller.actor, &action).await?;
    caller.change(&state, plan, action).await
}

/// Remove what a project must not take along to another team, such as earlier versions with shared
/// env vars
#[utoipa::path(post, path = "/projects/{id}/team-move/prepare",
    operation_id = "prepare_team_move",
    params(("id" = String, Path)), request_body = MoveToTeam,
    responses((status = 200, body = Changed<Id>)))]
async fn prepare(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<MoveToTeam>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, PrepareMove { project_id: id, team_id: new.team_id }).await
}
