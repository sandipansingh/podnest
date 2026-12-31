//! Removes a version for good: its containers, its images, and then its env vars.

use std::collections::BTreeSet;

use podnest_actions::areas::{
    moves::left,
    team_moves::{forget_version, versions_to_remove},
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, service_servers, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use crate::{Engine, compose, deploy::DEPLOY};

pub(super) async fn remove(
    engine: &Engine,
    project_id: &str,
    version: &deploys::Model,
) -> Result<()> {
    let _held = compose::lock_soon(&version.service_id).await?;
    let db = engine.cx.db.read();
    // It may have gone live while this waited.
    let now = versions_to_remove(&engine.cx, db, project_id).await?;
    if !now.iter().any(|one| one.id == version.id) {
        return Ok(());
    }
    for server in servers_of(engine, &version.service_id).await? {
        let host = engine.host(&server).await?;
        for container in host.list().await? {
            if container.labels.get(DEPLOY) == Some(&version.id) {
                host.remove(&container.id).await?;
            }
        }
        // `podnest-app/<service>:<deploy>`, and for a Compose project one for each of its services.
        let own = format!("podnest-app/{}", version.service_id);
        for image in host.images(&own).await? {
            let tag = image.rsplit_once(':').map_or("", |(_, tag)| tag);
            let rest = tag.strip_prefix(&*version.id);
            if !rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-')) {
                continue;
            }
            // Another version of it can run the same image, with its own env vars.
            let user = deploys::Entity::find()
                .filter(deploys::Column::Image.eq(&image))
                .filter(deploys::Column::Id.ne(&version.id));
            if user.one(db).await?.is_none() {
                host.remove_image(&image).await?;
            }
        }
    }
    let tx = engine.cx.db.begin_write().await?;
    forget_version(&tx, &version.id).await?;
    tx.commit().await
}

/// Every server that may have something of the service. All of them have to answer.
async fn servers_of(engine: &Engine, service_id: &str) -> Result<BTreeSet<String>> {
    let db = engine.cx.db.read();
    let service = services::Entity::find_by_id(service_id).one(db).await?;
    let copies = service_servers::Entity::find()
        .filter(service_servers::Column::ServiceId.eq(service_id))
        .all(db)
        .await?;
    let mut all: BTreeSet<_> = service.into_iter().map(|one| one.server_id).collect();
    all.extend(copies.into_iter().map(|one| one.server_id));
    all.extend(left(db, service_id).await?.into_iter().map(|one| one.server_id));
    Ok(all)
}
