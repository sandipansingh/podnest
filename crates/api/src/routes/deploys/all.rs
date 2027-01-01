//! Deploying everything in an environment at once.

use axum::extract::{Path, State};
use podnest_actions::{
    ActorKind,
    areas::deploys::{DeployAll, DeployedAll},
};
use podnest_db::kinds::DeployTrigger;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query};

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewDeploys {
    /// Leave out those that visitors see already. Without it, they get a new deploy too
    pub only_not_live: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StartedDeploys {
    /// Each got a deploy, which waits for its turn
    pub started: Vec<StartedDeploy>,
    /// These got none
    pub skipped: Vec<SkippedDeploy>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StartedDeploy {
    pub service_id: String,
    pub name: String,
    pub deploy_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SkippedDeploy {
    pub service_id: String,
    pub name: String,
    /// Why, in words for people
    pub reason: String,
}

/// Deploy everything in an environment
///
/// Every app and Compose project gets a deploy of its newest code. What cannot be deployed now is
/// left out, such as an app that somebody stopped. `warnings` of a look first (`?plan=true`) say
/// which ones and why.
#[utoipa::path(post, path = "/environments/{id}/deploys", operation_id = "deploy_environment",
    params(("id" = String, Path)), request_body = NewDeploys,
    responses((status = 200, body = Changed<StartedDeploys>)))]
pub async fn create_all(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDeploys>,
) -> Result<ChangeAnswer<DeployedAll>, ApiError> {
    let mut action = DeployAll::new(id, &caller.actor.id);
    action.only_not_live = new.only_not_live.unwrap_or_default();
    if caller.actor.kind != ActorKind::Person {
        action.trigger = DeployTrigger::Api;
    }
    caller.change(&state, plan, action).await
}
