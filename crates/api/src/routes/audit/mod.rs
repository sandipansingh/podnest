//! The audit log, undo, and the bin.

mod bin;
mod export;
mod history;
mod limit;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{areas::audit::SetHistoryLimit, first_broken_record};
use podnest_db::{
    entities::audit_events,
    sea_orm::{EntityTrait, PaginatorTrait},
};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;
use utoipa::ToSchema;
use utoipa_axum::{router::UtoipaMethodRouter, routes};

use self::{
    bin::{__path_bin, __path_restore, bin, restore},
    export::{__path_export, export},
    history::{AuditEvent, Search, describe, install_log},
    limit::{__path_read_limit, __path_set_limit, read_limit, set_limit},
};
use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    answer::describe_change,
    guard::operations_mut,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(export))
        .read(routes!(check))
        .read(routes!(read_limit))
        .change::<SetHistoryLimit>(routes!(set_limit))
        .read(opposite(routes!(undo)))
        .read(routes!(bin))
        .read(opposite(routes!(restore)))
}

/// The audit log, newest first
#[utoipa::path(get, path = "/audit-events", operation_id = "list_audit_events",
    params(PageQuery, Search), responses((status = 200, body = Page<AuditEvent>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(search): Query<Search>,
) -> Answer<Page<AuditEvent>> {
    let db = &state.cx.db;
    let rows = search.rows(db, &caller).await?;
    let id = audit_events::Column::Id;
    let id_of = |event: &audit_events::Model| event.id.clone();
    let Page { items, next } =
        page.read(db.read(), rows, id, Order::NewestFirst, id_of, Some).await?;
    Ok(Json(Page { items: describe(db, items).await?, next }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuditCheck {
    pub ok: bool,
    /// How many records the whole install has.
    pub records: u64,
    /// The `sequence` of the first record that someone changed, or that follows a missing one.
    pub first_broken: Option<i64>,
}

/// It reads the whole log, so there is only one check at a time.
static CHECK: Mutex<()> = Mutex::const_new(());

/// Check that nobody changed or removed a record
///
/// The records of all teams form one chain, so this checks the whole install. Only the first team may do it.
#[utoipa::path(get, path = "/audit-events/check", operation_id = "check_audit_events",
    responses((status = 200, body = AuditCheck)))]
async fn check(State(state): State<AppState>, caller: Caller) -> Answer<AuditCheck> {
    caller.require("audit.read", &install_log(&state.cx.db).await?)?;
    let _alone = CHECK.lock().await;
    let records = audit_events::Entity::find().count(state.cx.db.read()).await?;
    let first_broken = first_broken_record(&state.cx.db).await?;
    if let Some(sequence) = first_broken {
        tracing::error!("the audit log was changed: record {sequence} is broken");
    }
    Ok(Json(AuditCheck { ok: first_broken.is_none(), records, first_broken }))
}

/// Take a change back
#[utoipa::path(post, path = "/audit-events/{id}/undo", operation_id = "undo",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Value>)))]
async fn undo(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Value>, ApiError> {
    take_back(&state, &caller, plan, &id).await
}

async fn take_back(
    state: &AppState,
    caller: &Caller,
    plan: PlanOnly,
    event_id: &str,
) -> Result<ChangeAnswer<Value>, ApiError> {
    if plan.plan {
        let change = podnest_actions::preview_undo(&state.cx, &caller.actor, event_id).await?;
        return Ok(ChangeAnswer::Preview(change));
    }
    let outcome = podnest_actions::undo(&state.cx, &caller.actor, event_id).await?;
    state.engine.wake();
    Ok(outcome.into())
}

/// Describes a route that runs whichever action takes a change back, so it has no fixed name.
fn opposite(mut route: UtoipaMethodRouter<AppState>) -> UtoipaMethodRouter<AppState> {
    for item in route.1.paths.values_mut() {
        operations_mut(item).for_each(describe_change);
    }
    route
}
