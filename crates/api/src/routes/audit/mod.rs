//! The audit log, undo, and the bin.

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::Target;
use podnest_db::{
    entities::audit_events,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, Query, Routes,
    later::{self, Id},
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(list)).read(routes!(undo)).planned([
        later::read::<String>("/audit-events/export", "The audit log as a file"),
        later::list::<BinItem>("/bin", "What was deleted in the last 7 days"),
        later::act::<Id>(Method::POST, "/bin/{id}/restore", "Take something out of the bin"),
    ])
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuditEvent {
    pub id: String,
    pub sequence: i64,
    pub team_id: Option<String>,
    /// `person`, `api_key`, `mcp` or `system`.
    pub actor_type: String,
    pub actor_id: Option<String>,
    /// The name of the action. It ends in `.refused` if the permission was missing.
    pub action: String,
    pub target_type: String,
    pub target_id: Option<String>,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub ip: Option<String>,
    pub at: i64,
}

impl From<audit_events::Model> for AuditEvent {
    fn from(row: audit_events::Model) -> Self {
        Self {
            id: row.id,
            sequence: row.sequence,
            team_id: row.team_id,
            actor_type: row.actor_type,
            actor_id: row.actor_id,
            action: row.action,
            target_type: row.target_type,
            target_id: row.target_id,
            before: row.before.map(|json| json.0),
            after: row.after.map(|json| json.0),
            ip: row.ip,
            at: row.at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BinItem {
    pub id: String,
    /// `project`, `environment`, `service` or `volume`.
    pub kind: String,
    pub name: String,
    pub deleted_at: i64,
    /// When it is gone for good.
    pub purged_at: i64,
}

/// The audit log, newest first
#[utoipa::path(get, path = "/audit-events", operation_id = "list_audit_events", params(PageQuery),
    responses((status = 200, body = Page<AuditEvent>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<AuditEvent>> {
    // A record does not say which project it was about. So only people whose role covers the whole
    // team see its log.
    let teams = caller.access.team_ids().into_iter().filter(|team_id| {
        let target = Target {
            team_id: team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "record",
            id: None,
        };
        caller.access.allows("audit.read", &target)
    });
    let visible = Condition::any()
        .add(audit_events::Column::TeamId.is_in(teams))
        // Everyone sees their own sign-ins.
        .add(audit_events::Column::ActorId.eq(caller.actor.id.as_str()));
    let rows = audit_events::Entity::find().filter(visible);
    let page = page
        .read(
            state.cx.db.read(),
            rows,
            audit_events::Column::Id,
            Order::NewestFirst,
            |event| event.id.clone(),
            |event| Some(event.into()),
        )
        .await?;
    Ok(Json(page))
}

/// Take a change back
#[utoipa::path(post, path = "/audit-events/{id}/undo", operation_id = "undo",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Value>)))]
async fn undo(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<ChangeAnswer<Value>, ApiError> {
    let outcome = podnest_actions::undo(&state.cx, &caller.actor, &id).await?;
    state.engine.wake();
    Ok(outcome.into())
}
