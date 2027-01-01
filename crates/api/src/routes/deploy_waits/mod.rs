//! Whether the pushes of an app wait for their tests, and which version waits now. Also which apps go
//! live before another one.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    deploy_waits::{
        Held, HeldState, SetDeployWait, WaitState,
        apps::{AppsBefore, SetAppsBefore, apps_before},
        held, is_possible, rule,
    },
    services::{Found, SourceSpec},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DeployWait {
    /// Whether Podnest can read the tests of this app. It has to come from a GitHub connection
    pub possible: bool,
    /// Off by default
    pub on: bool,
    /// Whether a commit without any test is deployed
    pub without_tests: bool,
    /// The newest version, if it is not deployed yet
    pub held: Option<HeldVersion>,
}

/// A version that waits for its tests
#[derive(Debug, Serialize, ToSchema)]
pub struct HeldVersion {
    pub commit: String,
    pub message: Option<String>,
    pub since: i64,
    /// `running`, `failed`, `no_tests`, or `unknown` if GitHub does not say it
    pub state: String,
    /// The tests that still run or failed
    pub tests: Vec<HeldTest>,
    /// Why GitHub could not be asked
    pub problem: Option<String>,
    /// Podnest looks again until then. Empty if it stopped
    pub until: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HeldTest {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditDeployWait {
    pub on: bool,
    /// Whether a commit without any test is deployed
    #[serde(default)]
    pub without_tests: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeployWaitState {
    pub on: bool,
    pub without_tests: bool,
}

/// The services that go live before this one when they are deployed at the same time
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct DeployAfter {
    /// The IDs of apps and Compose projects in the same environment. Empty means none, as at the start
    pub services: Vec<String>,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<SetDeployWait>(routes!(change))
        .read(routes!(read_before))
        .change::<SetAppsBefore>(routes!(change_before))
}

fn show(held: Held) -> HeldVersion {
    let state = match held.state {
        HeldState::Running => "running",
        HeldState::Failed => "failed",
        HeldState::NoTests => "no_tests",
        HeldState::Unknown => "unknown",
    };
    let tests = held.tests.into_iter().map(|test| HeldTest { name: test.name, url: test.url });
    HeldVersion {
        commit: held.commit,
        message: held.message,
        since: held.since,
        state: state.to_owned(),
        tests: tests.collect(),
        problem: held.problem,
        until: held.until,
    }
}

/// Whether pushes wait for their tests, and which version waits now
#[utoipa::path(get, path = "/services/{id}/deploy-wait", operation_id = "read_deploy_wait",
    params(("id" = String, Path)), responses((status = 200, body = DeployWait)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DeployWait> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let rule = rule(db, &id).await?;
    Ok(Json(DeployWait {
        possible: is_possible(SourceSpec::find(db, &id).await?.as_ref()),
        on: rule.is_some(),
        without_tests: rule.is_some_and(|rule| rule.without_tests),
        held: held(db, &id).await?.map(show),
    }))
}

/// Let pushes wait for their tests, or not any more
///
/// Only for apps from a GitHub connection. Whoever presses Deploy does not wait.
#[utoipa::path(put, path = "/services/{id}/deploy-wait", operation_id = "set_deploy_wait",
    params(("id" = String, Path)), request_body = EditDeployWait,
    responses((status = 200, body = Changed<DeployWaitState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditDeployWait>,
) -> Result<ChangeAnswer<WaitState>, ApiError> {
    let EditDeployWait { on, without_tests } = edit;
    caller.change(&state, plan, SetDeployWait { service_id: id, on, without_tests }).await
}

/// Which services go live before this one
#[utoipa::path(get, path = "/services/{id}/deploy-after", operation_id = "read_deploy_after",
    params(("id" = String, Path)), responses((status = 200, body = DeployAfter)))]
async fn read_before(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DeployAfter> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    Ok(Json(DeployAfter { services: apps_before(db, &id).await? }))
}

/// Let an app wait until others are live
///
/// It counts when they are deployed at the same time, such as by one push or by deploying a whole
/// environment. If one of them fails, this app is not deployed. Apps cannot wait for each other in a
/// circle.
#[utoipa::path(put, path = "/services/{id}/deploy-after", operation_id = "set_deploy_after",
    params(("id" = String, Path)), request_body = DeployAfter,
    responses((status = 200, body = Changed<DeployAfter>)))]
async fn change_before(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<DeployAfter>,
) -> Result<ChangeAnswer<AppsBefore>, ApiError> {
    caller.change(&state, plan, SetAppsBefore { service_id: id, services: edit.services }).await
}
