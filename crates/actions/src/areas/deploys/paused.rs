//! Automatic deploys of an app that are paused: what that means, and why it is so.

use std::collections::HashSet;

use podnest_core::{Result, created_at_ms};
use podnest_db::{
    entities::{deploys, services},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect},
};

/// Whether new versions wait for a person. The very first one does not: there is nothing else that
/// visitors could see.
pub fn holds_new_versions(service: &services::Model) -> bool {
    service.auto_deploy_paused_at.is_some() && service.live_deploy_id.is_some()
}

/// Those of these services that are paused because somebody went back to an earlier version. The
/// other paused ones were like that from the start, such as an imported app.
pub async fn went_back<'a>(
    db: &impl ConnectionTrait,
    services: impl IntoIterator<Item = &'a services::Model>,
) -> Result<HashSet<String>> {
    let mut back = HashSet::new();
    for service in services {
        let Some(paused) = service.auto_deploy_paused_at else { continue };
        // Only an app that had a version before the pause can go back to one. IDs sort by time.
        let first: Option<Option<String>> = deploys::Entity::find()
            .select_only()
            .column_as(deploys::Column::Id.min(), "first")
            .filter(deploys::Column::ServiceId.eq(&service.id))
            .into_tuple()
            .one(db)
            .await?;
        let made = first.flatten().and_then(|id| created_at_ms(&id));
        if made.is_some_and(|made| made < paused) {
            back.insert(service.id.clone());
        }
    }
    Ok(back)
}
