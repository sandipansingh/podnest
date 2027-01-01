//! Whether a server has enough free memory for a one-click service.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{LOCAL_SERVER, areas::templates::Definition};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{servers, services, templates as rows, usage_samples},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{Answer, AppState, Caller, Query};

/// An older number says nothing about now.
const FRESH_MS: i64 = 10 * 60 * 1000;

#[derive(Serialize, ToSchema)]
pub struct RoomForTemplate {
    /// How much all its containers used right after the start in its last test
    pub uses_mb: Option<u64>,
    /// Whether the server has less free. Empty if nobody knows
    pub too_little: Option<bool>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct On {
    /// Podnest's own server if it is left out
    server_id: Option<String>,
}

/// Whether a server has enough free memory for a one-click service
#[utoipa::path(get, path = "/templates/{slug}/memory", operation_id = "read_template_memory",
    params(("slug" = String, Path), On), responses((status = 200, body = RoomForTemplate)))]
pub(super) async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(slug): Path<String>,
    Query(on): Query<On>,
) -> Answer<RoomForTemplate> {
    let db = state.cx.db.read();
    let row = rows::Entity::find().filter(rows::Column::Slug.eq(slug)).one(db).await?;
    let row = row.ok_or_else(|| Error::not_found("template"))?;
    let server_id = on.server_id.as_deref().unwrap_or(LOCAL_SERVER);
    let server = servers::Entity::find_by_id(server_id).one(db).await?;
    let teams = caller.access.team_ids();
    // Podnest's own server is there for every team.
    let may = |server: &servers::Model| server.team_id.as_ref().is_none_or(|id| teams.contains(id));
    if !server.as_ref().is_some_and(may) {
        return Err(Error::not_found("server").into());
    }
    let uses_mb = Definition::read(&row.definition)?.uses_mb;
    let free_mb = free_mb(&state, server_id).await?;
    let too_little = uses_mb.zip(free_mb).map(|(uses, free)| free < uses);
    Ok(Json(RoomForTemplate { uses_mb, too_little }))
}

/// Another server is only known while its usage is measured.
pub(super) async fn free_mb(state: &AppState, server_id: &str) -> Result<Option<u64>> {
    if server_id == LOCAL_SERVER {
        return Ok(std::fs::read_to_string("/proc/meminfo").ok().and_then(|text| available(&text)));
    }
    let newest = newest(state, usage_samples::Column::ServerId, server_id).await?;
    Ok(newest.and_then(|row| {
        let free = row.memory_total_bytes?.saturating_sub(row.memory_bytes);
        u64::try_from(free / 1024 / 1024).ok()
    }))
}

/// What is free, and what the version that runs now gives back. Without monitoring nobody knows how
/// much that is.
pub(super) async fn free_for_update(state: &AppState, service_id: &str) -> Result<Option<u64>> {
    let service = services::Entity::find_by_id(service_id).one(state.cx.db.read()).await?;
    let Some(service) = service else { return Ok(None) };
    let free = free_mb(state, &service.server_id).await?;
    if service.live_deploy_id.is_none() {
        return Ok(free);
    }
    let used = newest(state, usage_samples::Column::ServiceId, service_id).await?;
    let used = used.and_then(|row| u64::try_from(row.memory_bytes / 1024 / 1024).ok());
    Ok(free.zip(used).map(|(free, used)| free + used))
}

async fn newest(
    state: &AppState,
    of: usage_samples::Column,
    id: &str,
) -> Result<Option<usage_samples::Model>> {
    Ok(usage_samples::Entity::find()
        .filter(of.eq(id))
        .filter(usage_samples::Column::At.gte(state.cx.clock.now_ms() - FRESH_MS))
        .order_by_desc(usage_samples::Column::Id)
        .one(state.cx.db.usage())
        .await?)
}

/// `text` is `/proc/meminfo`, which shows the whole server also inside a container.
fn available(text: &str) -> Option<u64> {
    let line = text.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? / 1024)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_what_is_available() {
        let text = "MemTotal: 4096000 kB\nMemFree: 100 kB\nMemAvailable: 2048000 kB\n";
        assert_eq!(super::available(text), Some(2000));
        assert_eq!(super::available("MemTotal: 4096000 kB\n"), None);
    }
}
