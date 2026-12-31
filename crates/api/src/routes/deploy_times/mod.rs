//! When an app is deployed: not at some times of the week, or once at a chosen time.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        deploy_times::{
            DeployTimes, PlanDeploy, SetDeployTimes, StartNow, UnplanDeploy, held, opens_at,
            planned, times,
        },
        services::Found,
    },
};
use podnest_db::{entities::deploys, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

/// When an app is deployed
#[derive(Debug, Serialize, ToSchema)]
pub struct ReadDeployTimes {
    /// When it is not deployed. Empty means that it always may be. Going back to an earlier version
    /// always works
    pub times: Option<DeployTimes>,
    /// If this is such a time: when it is over
    pub opens_at: Option<i64>,
    /// The deploy that waits until then
    pub waiting: Option<WaitingDeploy>,
    /// The deploy that somebody planned
    pub planned: Option<PlannedDeploy>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WaitingDeploy {
    pub deploy_id: String,
    pub number: i64,
    pub starts_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlannedDeploy {
    pub at: i64,
    /// Empty means the newest one at that time
    pub commit_sha: Option<String>,
    /// The person or key that planned it
    pub actor_id: Option<String>,
    /// Why it did not start
    pub error: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditDeployTimes {
    /// Empty takes all of them away
    pub times: Option<DeployTimes>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewPlannedDeploy {
    pub at: i64,
    /// Empty means the newest one at that time
    pub commit_sha: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct StartWaiting {
    /// The one that waits
    pub deploy_id: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<SetDeployTimes>(routes!(set))
        .change::<PlanDeploy>(routes!(plan_one))
        .change::<UnplanDeploy>(routes!(unplan))
        .change::<StartNow>(routes!(start_now))
}

/// When an app is deployed, and which deploy waits
#[utoipa::path(get, path = "/services/{id}/deploy-times", operation_id = "read_deploy_times",
    params(("id" = String, Path)), responses((status = 200, body = ReadDeployTimes)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ReadDeployTimes> {
    let db = state.cx.db.read();
    let target = Found::find_active(db, &id).await?.target();
    caller.require("services.read", &target)?;
    caller.require("deploys.read", &target)?;
    let waiting = match held(db, &id).await? {
        Some(held) => deploys::Entity::find_by_id(&held.deploy_id).one(db).await?.map(|deploy| {
            WaitingDeploy { deploy_id: deploy.id, number: deploy.number, starts_at: held.starts_at }
        }),
        None => None,
    };
    let planned = planned(db, &id).await?.map(|plan| PlannedDeploy {
        at: plan.at,
        commit_sha: plan.deploy.commit_sha().map(str::to_owned),
        actor_id: plan.deploy.actor_id,
        error: plan.error,
    });
    let opens_at = opens_at(db, &id, state.cx.clock.now_ms()).await?;
    Ok(Json(ReadDeployTimes { times: times(db, &id).await?, opens_at, waiting, planned }))
}

/// Choose the times of a week when an app is not deployed
///
/// Every deploy that is asked for then waits until the time is over, also one from a push. Only the
/// newest one starts. Going back to an earlier version never waits.
#[utoipa::path(put, path = "/services/{id}/deploy-times", operation_id = "set_deploy_times",
    params(("id" = String, Path)), request_body = EditDeployTimes,
    responses((status = 200, body = Changed<Id>)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditDeployTimes>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = SetDeployTimes { service_id: id, times: edit.times };
    caller.change(&state, plan, action).await
}

/// Deploy an app once at a chosen time
///
/// It replaces the one that was planned before.
#[utoipa::path(post, path = "/services/{id}/planned-deploy", operation_id = "plan_deploy",
    params(("id" = String, Path)), request_body = NewPlannedDeploy,
    responses((status = 200, body = Changed<Id>)))]
async fn plan_one(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPlannedDeploy>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = PlanDeploy::new(&id, new.at, new.commit_sha, &caller.actor);
    caller.change(&state, plan, action).await
}

/// Take away the planned deploy of an app
#[utoipa::path(delete, path = "/services/{id}/planned-deploy", operation_id = "unplan_deploy",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn unplan(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, UnplanDeploy { service_id: id }).await
}

/// Start a deploy that waits, although the app is not deployed at this time
#[utoipa::path(post, path = "/services/{id}/deploy-times/start-now",
    operation_id = "start_waiting_deploy", params(("id" = String, Path)),
    request_body = StartWaiting, responses((status = 200, body = Changed<Id>)))]
async fn start_now(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(start): Body<StartWaiting>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = StartNow { service_id: id, deploy_id: start.deploy_id };
    caller.change(&state, plan, action).await
}
