//! What would be gone if a server is lost today: for each service with data, its newest good copy
//! that is not on the same server. It only reads what `backups` saved.

use std::collections::{HashMap, HashSet};

use axum::{Json, extract::State};
use podnest_actions::LOCAL_SERVER;
use podnest_core::created_at_ms;
use podnest_db::{
    entities::{backup_plans, backup_stores, backups, services, volumes},
    kinds::{BackupReason, BackupState, ServiceKind, StoreKind, VolumeKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Places, Routes};

#[derive(Debug, Serialize, ToSchema)]
pub struct AtRisk {
    /// Services with data of their own. Those that would lose the most come first
    pub services: Vec<AtRiskService>,
    /// How many others have no data of their own. They come back from their code or image
    pub without_data: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AtRiskService {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub project_id: String,
    pub project_name: String,
    pub environment_name: String,
    /// The newest good copy that is not on its server. Without one, all its data would be gone
    pub safe: Option<SafeCopy>,
    /// A newer copy that is on the same server, and would be lost together with it
    pub same_server: Option<SafeCopy>,
    /// Whether a plan makes new copies outside its server
    pub planned: bool,
    /// Databases inside a project that have a copy of their own outside its server
    pub parts: Vec<SafePart>,
    /// Folders of the server that it uses. No backup holds them
    pub folders: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SafeCopy {
    pub backup_id: String,
    /// It holds the data of this moment. What came later would be lost
    pub made_at: i64,
    /// Whether it was restored once, to see that it works
    pub checked: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SafePart {
    /// Its name in the Compose file
    pub name: String,
    pub copy: SafeCopy,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// What would be lost if a server is gone
///
/// The newest good copy of every service with data, if it is not on the same server. To open copies
/// after Podnest's own server is lost, you also need the recovery file: see `/backup-recovery`.
#[utoipa::path(get, path = "/at-risk", operation_id = "read_at_risk",
    responses((status = 200, body = AtRisk)))]
async fn read(State(state): State<AppState>, caller: Caller) -> Answer<AtRisk> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let readable = places.with(&caller.access, "services.read", "service");
    let mut ids = places.with(&caller.access, "backups.read", "backup");
    ids.retain(|id| readable.contains(id));

    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids.clone()))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Name)
        .all(db)
        .await?;
    let found = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.in_subquery(Places::services(ids.clone())))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::MountPath)
        .all(db)
        .await?;
    let copies = backups::Entity::find()
        .filter(backups::Column::ServiceId.in_subquery(Places::services(ids.clone())))
        .filter(backups::Column::State.eq(BackupState::Done))
        .filter(backups::Column::VerifyResult.is_null())
        // The data that somebody did not want any more, and a file from elsewhere.
        .filter(
            backups::Column::Reason.is_not_in([BackupReason::BeforeRestore, BackupReason::Upload]),
        )
        .order_by_desc(backups::Column::Id)
        .all(db)
        .await?;
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.in_subquery(Places::services(ids)))
        .filter(backup_plans::Column::Enabled.eq(true))
        .filter(backup_plans::Column::Part.is_null())
        .all(db)
        .await?;
    let stores = backup_stores::Entity::find().all(db).await?;
    // Such a place is a folder of Podnest's own server.
    let here: HashSet<_> =
        stores.into_iter().filter(|s| s.kind == StoreKind::Local).map(|s| s.id).collect();

    let mut of_volumes: HashMap<String, Vec<volumes::Model>> = HashMap::new();
    for volume in found {
        of_volumes.entry(volume.service_id.clone()).or_default().push(volume);
    }
    let (mut all, mut without_data) = (Vec::new(), 0);
    for row in rows {
        let Some(place) = places.get(&row.environment_id) else { continue };
        let volumes = of_volumes.remove(&row.id).unwrap_or_default();
        let has = |kind| volumes.iter().any(|volume| volume.kind == kind);
        if row.kind != ServiceKind::Database && !has(VolumeKind::Volume) && !has(VolumeKind::Folder)
        {
            without_data += 1;
            continue;
        }
        let outside = |store: &String| row.server_id != LOCAL_SERVER || !here.contains(store);
        let own = || copies.iter().filter(|copy| copy.service_id.as_ref() == Some(&row.id));
        let whole = || own().filter(|copy| copy.part.is_none());
        let safe = whole().find(|copy| outside(&copy.store_id)).map(copy_of);
        let same_server = whole().next().filter(|copy| !outside(&copy.store_id)).map(copy_of);
        let mut parts: Vec<SafePart> = Vec::new();
        for copy in own().filter(|copy| outside(&copy.store_id)) {
            let Some(name) = &copy.part else { continue };
            if !parts.iter().any(|part| part.name == *name) {
                parts.push(SafePart { name: name.clone(), copy: copy_of(copy) });
            }
        }
        let folders = volumes.iter().filter(|volume| volume.kind == VolumeKind::Folder);
        all.push(AtRiskService {
            planned: plans
                .iter()
                .any(|plan| plan.service_id.as_ref() == Some(&row.id) && outside(&plan.store_id)),
            folders: folders.map(|volume| volume.mount_path.clone()).collect(),
            project_id: place.project.id.clone(),
            project_name: place.project.name.clone(),
            environment_name: place.environment.name.clone(),
            id: row.id,
            name: row.name,
            kind: row.kind,
            safe,
            same_server,
            parts,
        });
    }
    // Those without a copy come first, and then those with the oldest one.
    all.sort_by_key(|service| service.safe.as_ref().map(|copy| copy.made_at));
    Ok(Json(AtRisk { services: all, without_data }))
}

fn copy_of(row: &backups::Model) -> SafeCopy {
    SafeCopy {
        backup_id: row.id.clone(),
        made_at: created_at_ms(&row.id).unwrap_or_default(),
        checked: row.verified_at.is_some(),
    }
}
