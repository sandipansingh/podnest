//! How long the history is kept.

use axum::{Json, extract::State};
use podnest_actions::areas::audit::{SetHistoryLimit, keep, keep_target};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Answer, ApiError, AppState, Body, Caller, ChangeAnswer, PlanOnly, Query};

#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryLimit {
    /// Empty if the history is kept for good.
    pub days: Option<i64>,
    /// When the first old records are deleted, 7 days after the choice. In milliseconds.
    pub begins_at: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewHistoryLimit {
    /// 90, 180, 365 or 730. Empty keeps the history for good.
    pub days: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryLimitChanged {
    /// Pass it to `POST /audit-events/{id}/undo` to take the change back.
    pub audit_event_id: String,
}

/// How long the history is kept
#[utoipa::path(get, path = "/audit-events/limit", operation_id = "read_history_limit",
    responses((status = 200, body = HistoryLimit)))]
pub async fn read_limit(State(state): State<AppState>, caller: Caller) -> Answer<HistoryLimit> {
    let db = state.cx.db.read();
    caller.require("settings.read", &keep_target(db).await?)?;
    let keep = keep(db).await?;
    Ok(Json(HistoryLimit { days: keep.days, begins_at: keep.begins_at() }))
}

/// Choose how long the history is kept
///
/// For the whole install. Without this setting it is kept for good. Older records are deleted for
/// good, for the first time 7 days after this change.
#[utoipa::path(put, path = "/audit-events/limit", operation_id = "set_history_limit",
    request_body = NewHistoryLimit, responses((status = 200, body = HistoryLimitChanged)))]
pub async fn set_limit(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(NewHistoryLimit { days }): Body<NewHistoryLimit>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, SetHistoryLimit { days }).await
}
