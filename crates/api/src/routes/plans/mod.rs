//! Changes that wait for a person's approval.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderName, header::CACHE_CONTROL},
};
use podnest_actions::Target;
use podnest_core::Error;
use podnest_db::{
    entities::plans,
    kinds::PlanState,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .read(routes!(approve))
        .read(routes!(reject))
        .read(routes!(reveal))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Plan {
    pub id: String,
    pub team_id: String,
    /// Empty if the change is not about one project.
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub environment_id: Option<String>,
    pub environment_name: Option<String>,
    /// The one item that changes, such as a `project`. Names are those from when the plan was made.
    pub target_type: String,
    pub target_id: Option<String>,
    pub target_name: Option<String>,
    /// What the item is a part of, such as the app of an env var.
    pub scope_name: Option<String>,
    /// Whether the plan sets a value that is not in `preview`. `POST /plans/{id}/reveal` shows it.
    pub hidden_value: bool,
    /// The audit record that it takes back, if it is an undo. It may bring back an older value,
    /// which nothing shows.
    pub undo_of: Option<String>,
    pub actor_type: String,
    pub actor_id: String,
    pub action: String,
    /// `before`, `after` and `warnings`.
    pub preview: Value,
    pub state: PlanState,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub expires_at: i64,
}

impl Plan {
    fn new(row: plans::Model, now_ms: i64) -> Self {
        // An old plan is only marked as expired when someone tries to decide it.
        let over = row.state == PlanState::Waiting && row.expires_at <= now_ms;
        Self {
            id: row.id,
            team_id: row.team_id,
            project_id: row.project_id,
            project_name: row.project_name,
            environment_id: row.environment_id,
            environment_name: row.environment_name,
            target_type: row.target_type,
            target_id: row.target_id,
            target_name: row.target_name,
            scope_name: row.scope_name,
            hidden_value: row.hidden_value,
            undo_of: row.undo_of,
            actor_type: row.actor_type,
            actor_id: row.actor_id,
            action: row.action,
            preview: row.preview.0,
            state: if over { PlanState::Expired } else { row.state },
            decided_by: row.decided_by,
            decided_at: row.decided_at,
            expires_at: row.expires_at,
        }
    }
}

/// Everyone sees their own plans, also a key that may do nothing but its one job.
fn require_read(caller: &Caller, plan: &plans::Model) -> Result<(), Error> {
    let target = Target {
        team_id: plan.team_id.clone(),
        project_id: plan.project_id.clone(),
        environment_id: plan.environment_id.clone(),
        kind: "plan",
        id: Some(plan.id.clone()),
    };
    if plan.actor_id == caller.actor.id && caller.access.sees_team(&plan.team_id) {
        return Ok(());
    }
    caller.require("plans.read", &target)
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Filter {
    /// Only plans in this state, such as `waiting`.
    #[param(inline)]
    state: Option<PlanState>,
}

impl Filter {
    fn condition(&self, now_ms: i64) -> Condition {
        let state = |state: PlanState| Condition::all().add(plans::Column::State.eq(state));
        match self.state {
            None => Condition::all(),
            Some(PlanState::Waiting) => {
                state(PlanState::Waiting).add(plans::Column::ExpiresAt.gt(now_ms))
            }
            Some(PlanState::Expired) => Condition::any()
                .add(state(PlanState::Expired))
                .add(state(PlanState::Waiting).add(plans::Column::ExpiresAt.lte(now_ms))),
            Some(other) => state(other),
        }
    }
}

/// Plans, newest first
#[utoipa::path(get, path = "/plans", operation_id = "list_plans", params(PageQuery, Filter),
    responses((status = 200, body = Page<Plan>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(filter): Query<Filter>,
) -> Answer<Page<Plan>> {
    let now = state.cx.clock.now_ms();
    let rows = plans::Entity::find()
        .filter(plans::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(filter.condition(now));
    let show =
        |plan: plans::Model| require_read(&caller, &plan).is_ok().then(|| Plan::new(plan, now));
    let db = state.cx.db.read();
    let id_of = |plan: &plans::Model| plan.id.clone();
    Ok(Json(page.read(db, rows, plans::Column::Id, Order::NewestFirst, id_of, show).await?))
}

/// One plan, such as to see whether it was approved
#[utoipa::path(get, path = "/plans/{id}", operation_id = "read_plan",
    params(("id" = String, Path)), responses((status = 200, body = Plan)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Plan> {
    let plan = plans::Entity::find_by_id(id)
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("plan"))?;
    require_read(&caller, &plan)?;
    Ok(Json(Plan::new(plan, state.cx.clock.now_ms())))
}

/// Approve a plan and carry it out
#[utoipa::path(post, path = "/plans/{id}/approve", operation_id = "approve_plan",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Value>)))]
async fn approve(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<ChangeAnswer<Value>, ApiError> {
    let outcome = podnest_actions::approve(&state.cx, &caller.actor, &id).await?;
    state.engine.wake();
    Ok(outcome.into())
}

/// Turn a plan down
#[utoipa::path(post, path = "/plans/{id}/reject", operation_id = "reject_plan",
    params(("id" = String, Path)), responses((status = 200, body = Id)))]
async fn reject(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Id> {
    podnest_actions::reject(&state.cx, &caller.actor, &id).await?;
    Ok(Json(Id { id }))
}

#[derive(Serialize, ToSchema)]
struct Revealed {
    /// By name. An env var has only `value`.
    values: BTreeMap<&'static str, String>,
}

/// Show the new values that a plan hides
///
/// Only for a signed-in person who may approve it, and only while it waits. It is written to the
/// history, without the values.
#[utoipa::path(post, path = "/plans/{id}/reveal", operation_id = "reveal_plan",
    params(("id" = String, Path)), responses((status = 200, body = Revealed)))]
async fn reveal(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<([(HeaderName, &'static str); 1], Json<Revealed>), ApiError> {
    let values = podnest_actions::reveal(&state.cx, &caller.actor, &id).await?;
    let values = values.into_iter().map(|(name, value)| (name, value.expose().to_owned()));
    Ok(([(CACHE_CONTROL, "no-store")], Json(Revealed { values: values.collect() })))
}
