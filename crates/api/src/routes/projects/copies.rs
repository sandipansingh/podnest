//! Copying projects, environments and services, and moving an app to another environment.

use axum::extract::{Path, State};
use podnest_actions::{
    Ref,
    areas::copies::{ChangeEnvironment, DuplicateEnvironment, DuplicateProject, DuplicateService},
};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewDuplicate {
    /// The name of the copy.
    pub name: String,
}

/// Copy a project
///
/// With its environments, services and env vars, but without data, domains and deploys. Copied
/// databases start empty. `warnings` of a look first (`?plan=true`) name what is left out.
#[utoipa::path(post, path = "/projects/{id}/duplicate", operation_id = "duplicate_project",
    params(("id" = String, Path)), request_body = NewDuplicate,
    responses((status = 200, body = Changed<Id>)))]
pub async fn project(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDuplicate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DuplicateProject::new(id, new.name)).await
}

/// Copy an environment inside its project
#[utoipa::path(post, path = "/environments/{id}/duplicate", operation_id = "duplicate_environment",
    params(("id" = String, Path)), request_body = NewDuplicate,
    responses((status = 200, body = Changed<Id>)))]
pub async fn environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDuplicate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DuplicateEnvironment::new(id, new.name)).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewServiceDuplicate {
    /// The name of the copy.
    pub name: String,
    /// Empty means the environment of the original.
    pub environment_id: Option<String>,
    /// Empty means the server of the original.
    pub server_id: Option<String>,
}

/// Copy an app or a database
#[utoipa::path(post, path = "/services/{id}/duplicate", operation_id = "duplicate_service",
    params(("id" = String, Path)), request_body = NewServiceDuplicate,
    responses((status = 200, body = Changed<Id>)))]
pub async fn service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewServiceDuplicate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut copy = DuplicateService::new(id, new.name);
    copy.environment_id = new.environment_id;
    copy.server_id = new.server_id;
    caller.change(&state, plan, copy).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct OtherEnvironment {
    /// It may be in another project of the same team.
    pub environment_id: String,
}

/// Move an app to another environment
#[utoipa::path(post, path = "/services/{id}/change-environment",
    operation_id = "change_service_environment",
    params(("id" = String, Path)), request_body = OtherEnvironment,
    responses((status = 200, body = Changed<Id>)))]
pub async fn change_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<OtherEnvironment>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = ChangeEnvironment { service_id: id, environment_id: new.environment_id };
    caller.change(&state, plan, action).await
}
