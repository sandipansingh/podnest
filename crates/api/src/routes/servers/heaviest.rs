//! What each app on a server uses right now.

use std::{cmp::Reverse, collections::HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_db::{
    entities::{service_servers, services, usage_samples},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde::Serialize;
use utoipa::ToSchema;

use super::{find, makes_in, may_use, target};
use crate::{Answer, AppState, Caller, Places};

/// It is measured once a minute. Older numbers belong to something that no longer runs.
const NEWEST_MS: i64 = 3 * 60 * 1000;

#[derive(Debug, Serialize, ToSchema)]
pub struct HeaviestServices {
    /// The one with the most memory first. One that was not measured in the last minutes is left
    /// out, and so are all while monitoring is switched off
    pub items: Vec<ServiceUsageNow>,
}

/// What one service uses. With copies on several servers, it is the sum of all of them
#[derive(Debug, Serialize, ToSchema)]
pub struct ServiceUsageNow {
    pub service_id: String,
    pub at: i64,
    /// Thousandths of one core that were busy
    pub cpu_milli: i64,
    pub memory_bytes: i64,
}

/// What the services on a server use right now
///
/// Only those whose usage you may see.
#[utoipa::path(get, path = "/servers/{id}/heaviest", operation_id = "list_heaviest_services",
    params(("id" = String, Path)), responses((status = 200, body = HeaviestServices)))]
pub async fn heaviest(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<HeaviestServices> {
    let db = state.cx.db.read();
    let server = find(db, &id).await?;
    let places = Places::load(db, &caller.access).await?;
    if !may_use(&caller, &makes_in(&places, &caller), &server) {
        let first = podnest_actions::instance_team(db).await?;
        caller.require("servers.read", &target(&server, &first))?;
    }
    let copies = service_servers::Entity::find()
        .select_only()
        .column(service_servers::Column::ServiceId)
        .filter(service_servers::Column::ServerId.eq(&id))
        .into_tuple::<String>()
        .all(db)
        .await?;
    let here = Condition::any()
        .add(services::Column::ServerId.eq(&id))
        .add(services::Column::Id.is_in(copies));
    let ids = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(here)
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::EnvironmentId.is_in(places.with(
            &caller.access,
            "usage.read",
            "service",
        )))
        .into_tuple::<String>()
        .all(db)
        .await?;
    let samples = usage_samples::Entity::find()
        .filter(usage_samples::Column::ServiceId.is_in(ids))
        .filter(usage_samples::Column::At.gte(state.cx.clock.now_ms() - NEWEST_MS))
        .order_by_asc(usage_samples::Column::At)
        .all(state.cx.db.usage())
        .await?;
    // The oldest come first, so the newest of each service stays.
    let newest: HashMap<_, _> =
        samples.into_iter().filter_map(|row| Some((row.service_id.clone()?, row))).collect();
    let mut items: Vec<_> = newest
        .into_iter()
        .map(|(service_id, row)| ServiceUsageNow {
            service_id,
            at: row.at,
            cpu_milli: row.cpu_milli,
            memory_bytes: row.memory_bytes,
        })
        .collect();
    items.sort_by_key(|one| (Reverse((one.memory_bytes, one.cpu_milli)), one.service_id.clone()));
    Ok(Json(HeaviestServices { items }))
}
