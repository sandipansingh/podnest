//! The audit log, undo, and the bin.

mod export;
mod history;

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::first_broken_record;
use podnest_core::Error;
use podnest_db::{
    entities::audit_events,
    sea_orm::{EntityTrait, PaginatorTrait},
};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;
use utoipa::ToSchema;
use utoipa_axum::routes;

use self::{
    export::{__path_export, export},
    history::{AuditEvent, Search, describe, readable_teams},
};
use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::{self, Id},
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(export))
        .read(routes!(check))
        .read(routes!(undo))
        .planned([
            later::list::<BinItem>("/bin", "What was deleted in the last 7 days"),
            later::act::<Id>(Method::POST, "/bin/{id}/restore", "Take something out of the bin"),
        ])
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
#[utoipa::path(get, path = "/audit-events", operation_id = "list_audit_events",
    params(PageQuery, Search), responses((status = 200, body = Page<AuditEvent>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(search): Query<Search>,
) -> Answer<Page<AuditEvent>> {
    let db = &state.cx.db;
    let rows = search.rows(&caller)?;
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
/// The records of all teams form one chain, so this checks the whole install.
#[utoipa::path(get, path = "/audit-events/check", operation_id = "check_audit_events",
    responses((status = 200, body = AuditCheck)))]
async fn check(State(state): State<AppState>, caller: Caller) -> Answer<AuditCheck> {
    if readable_teams(&caller).is_empty() {
        return Err(Error::Forbidden { permission: "audit.read".to_owned() }.into());
    }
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
    if plan.plan {
        // Whoever asks only for a look must never get the change instead.
        return Err(Error::NotBuiltYet.into());
    }
    let outcome = podnest_actions::undo(&state.cx, &caller.actor, &id).await?;
    state.engine.wake();
    Ok(outcome.into())
}
