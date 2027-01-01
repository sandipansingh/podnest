//! What a waiting deploy waits for, in words. The queue of a server is shared by all teams, so a
//! name is only told to those who may see that deploy anyway.

use std::collections::{HashMap, HashSet};

use podnest_actions::{
    Access,
    areas::deploys::turns::{WaitsFor, waits},
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, services},
    kinds::DeployState,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect},
};

use crate::Places;

/// By the ID of the deploy. One that waits for nothing is not in it.
pub(super) async fn texts(
    db: &impl ConnectionTrait,
    now_ms: i64,
    access: &Access,
    rows: &[deploys::Model],
) -> Result<HashMap<String, String>> {
    if rows.iter().all(|row| row.state != DeployState::Queued) {
        return Ok(HashMap::new());
    }
    let waits = waits(db, now_ms, rows).await?;
    let room = |wait: &WaitsFor| match wait {
        WaitsFor::Room(deploys) => deploys.clone(),
        _ => vec![],
    };
    let ids: HashSet<String> = waits.values().flat_map(room).map(|row| row.service_id).collect();
    let mut names: HashMap<String, String> = HashMap::new();
    if !ids.is_empty() {
        let places = Places::load(db, access).await?;
        let seen = Places::services(places.with(access, "deploys.read", "deploy"));
        let rows = services::Entity::find()
            .select_only()
            .columns([services::Column::Id, services::Column::Name])
            .filter(services::Column::Id.is_in(ids))
            .filter(services::Column::Id.in_subquery(seen))
            .into_tuple::<(String, String)>();
        names.extend(rows.all(db).await?);
    }
    let text = |wait: WaitsFor| match wait {
        WaitsFor::Earlier(number) => format!("Waits for deploy {number} of this app"),
        WaitsFor::Room(deploys) => deploys
            .iter()
            .find_map(|row| {
                let name = names.get(&row.service_id)?;
                Some(format!("Waits for {name}, deploy {}", row.number))
            })
            .unwrap_or_else(|| "Waits for another deploy on this server".to_owned()),
        WaitsFor::Server => "Waits until this server is ready".to_owned(),
    };
    Ok(waits.into_iter().map(|(id, wait)| (id, text(wait))).collect())
}
