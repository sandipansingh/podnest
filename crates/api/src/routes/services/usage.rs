//! What an app uses. Engine measures it once a minute, while monitoring is switched on.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::services::Found;
use podnest_db::{
    entities::usage_samples,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::usage_history::{self, Of, Since, UsageHistory};
use crate::{
    Answer, AppState, Caller, Page, Query,
    list::{Order, PageQuery},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Usage {
    pub at: i64,
    /// Thousandths of one core that were busy
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    /// Not measured for services yet, so always 0
    pub disk_bytes: i64,
    pub net_in: i64,
    pub net_out: i64,
}

impl From<usage_samples::Model> for Usage {
    fn from(row: usage_samples::Model) -> Self {
        Self {
            at: row.at,
            cpu_milli: row.cpu_milli,
            memory_bytes: row.memory_bytes,
            disk_bytes: row.disk_bytes,
            net_in: row.net_in,
            net_out: row.net_out,
        }
    }
}

/// Memory, CPU and network over time
///
/// The newest first, one for each minute. It is empty while monitoring is switched off.
#[utoipa::path(get, path = "/services/{id}/usage", operation_id = "list_service_usage",
    params(("id" = String, Path), PageQuery), responses((status = 200, body = Page<Usage>)))]
pub async fn usage(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Usage>> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    caller.require("usage.read", &found.target())?;
    let samples = usage_samples::Entity::find().filter(usage_samples::Column::ServiceId.eq(id));
    let id_of = |row: &usage_samples::Model| row.id.clone();
    let show = |row: usage_samples::Model| Some(row.into());
    let (db, by) = (state.cx.db.usage(), usage_samples::Column::Id);
    Ok(Json(page.read(db, samples, by, Order::NewestFirst, id_of, show).await?))
}

/// Memory, CPU and network for a chart, up to 30 days
#[utoipa::path(get, path = "/services/{id}/usage/history",
    operation_id = "read_service_usage_history",
    params(("id" = String, Path), Since), responses((status = 200, body = UsageHistory)))]
pub async fn history(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(since): Query<Since>,
) -> Answer<UsageHistory> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    caller.require("usage.read", &found.target())?;
    Ok(Json(usage_history::read(&state, Of::Service, &id, &since).await?))
}
