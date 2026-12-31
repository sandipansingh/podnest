//! Where the log of a service is copied to.

use std::collections::BTreeSet;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    log_export::{self, Saved, SetLogTargets},
    services::Found,
};
use podnest_db::{
    entities::connections,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(list)).change::<SetLogTargets>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LogTarget {
    pub connection_id: String,
    pub name: String,
    pub provider: String,
    /// `ok` if the last lines arrived, `failing` if they did not, `unchecked` before the first ones
    pub status: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct LogTargets {
    /// Connections of the kind `logs`, 5 at most. Replaces the whole list, and an empty one stops it
    pub connection_ids: Vec<String>,
}

/// Where the log of a service is copied to
#[utoipa::path(get, path = "/services/{id}/log-targets", operation_id = "list_log_targets",
    params(("id" = String, Path)), responses((status = 200, body = Page<LogTarget>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<LogTarget>> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let rows = connections::Entity::find()
        .filter(connections::Column::TeamId.eq(found.place.project.team_id))
        .filter(connections::Column::Id.is_in(log_export::of(db, &id).await?.into_keys()))
        .order_by_asc(connections::Column::Id)
        .all(db)
        .await?;
    let show = |row: connections::Model| LogTarget {
        connection_id: row.id,
        name: row.name,
        provider: row.provider,
        status: row.status,
    };
    Ok(Json(Page { items: rows.into_iter().map(show).collect(), next: None }))
}

/// Copy the log of a service to other places, or stop it
#[utoipa::path(put, path = "/services/{id}/log-targets", operation_id = "change_log_targets",
    params(("id" = String, Path)), request_body = LogTargets,
    responses((status = 200, body = Changed<LogTargets>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(targets): Body<LogTargets>,
) -> Result<ChangeAnswer<Saved>, ApiError> {
    let connection_ids: BTreeSet<String> = targets.connection_ids.into_iter().collect();
    caller.change(&state, plan, SetLogTargets { service_id, connection_ids }).await
}
