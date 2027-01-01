//! Whether Podnest looks for new commits of an app by itself.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    git_polls::{PollState, SetGitPoll, last, rule, why_not},
    services::{Found, SourceSpec},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct GitPoll {
    /// Why Podnest cannot look for new commits here. Empty if it can
    pub cannot: Option<String>,
    /// 5, 15 or 60. Empty if it is off, as by default
    pub every_minutes: Option<u32>,
    /// When Podnest looked last
    pub looked_at: Option<i64>,
    /// Why the last look did not work. After that, Podnest looks less often
    pub problem: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditGitPoll {
    /// 5, 15 or 60. Empty switches it off
    pub every_minutes: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GitPollState {
    pub every_minutes: Option<u32>,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetGitPoll>(routes!(change))
}

/// Whether Podnest looks for new commits by itself, and how the last look went
#[utoipa::path(get, path = "/services/{id}/git-poll", operation_id = "read_git_poll",
    params(("id" = String, Path)), responses((status = 200, body = GitPoll)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<GitPoll> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let source = SourceSpec::find(db, &id).await?;
    let looked = last(db, &id).await?;
    Ok(Json(GitPoll {
        cannot: why_not(&found.place, source.as_ref()).map(str::to_owned),
        every_minutes: rule(db, &id).await?,
        looked_at: looked.as_ref().map(|looked| looked.at),
        problem: looked.and_then(|looked| looked.problem),
    }))
}

/// Look for new commits every few minutes and deploy them, or not any more
///
/// For apps whose Git host cannot reach Podnest. All rules for pushes count here too.
#[utoipa::path(put, path = "/services/{id}/git-poll", operation_id = "set_git_poll",
    params(("id" = String, Path)), request_body = EditGitPoll,
    responses((status = 200, body = Changed<GitPollState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditGitPoll>,
) -> Result<ChangeAnswer<PollState>, ApiError> {
    let action = SetGitPoll { service_id: id, every_minutes: edit.every_minutes };
    caller.change(&state, plan, action).await
}
