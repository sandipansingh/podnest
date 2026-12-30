//! Changes that wait for a person's approval.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::Target;
use podnest_db::{
    entities::plans,
    kinds::PlanState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(list)).read(routes!(approve)).read(routes!(reject))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Plan {
    pub id: String,
    pub team_id: String,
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

/// Plans, newest first
#[utoipa::path(get, path = "/plans", operation_id = "list_plans", params(PageQuery),
    responses((status = 200, body = Page<Plan>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Plan>> {
    let rows = plans::Entity::find().filter(plans::Column::TeamId.is_in(caller.access.team_ids()));
    let now = state.cx.clock.now_ms();
    let show = |plan: plans::Model| {
        let target = Target {
            team_id: plan.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "plan",
            id: Some(plan.id.clone()),
        };
        let own = plan.actor_id == caller.actor.id;
        let over = plan.state == PlanState::Waiting && plan.expires_at <= now;
        if !own && !caller.access.allows("plans.read", &target) {
            return None;
        }
        Some(Plan {
            id: plan.id,
            team_id: plan.team_id,
            actor_type: plan.actor_type,
            actor_id: plan.actor_id,
            action: plan.action,
            preview: plan.preview.0,
            state: if over { PlanState::Expired } else { plan.state },
            decided_by: plan.decided_by,
            decided_at: plan.decided_at,
            expires_at: plan.expires_at,
        })
    };
    let db = state.cx.db.read();
    let id_of = |plan: &plans::Model| plan.id.clone();
    Ok(Json(page.read(db, rows, plans::Column::Id, Order::NewestFirst, id_of, show).await?))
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
