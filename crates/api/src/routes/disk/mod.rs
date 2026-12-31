//! The disk space of an app.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        disk::{self, WatchDisk, Watched},
        services::Found,
        volumes,
    },
};
use podnest_db::kinds::VolumeKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<WatchDisk>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DiskSpace {
    /// What was chosen for this app. Empty while it is not measured
    pub watched: Option<Watched>,
    /// Empty before the first count, which comes within minutes
    pub measured: Option<MeasuredSpace>,
    /// Why the last count failed. The numbers are older then
    pub problem: Option<String>,
    /// Podnest stopped the app because of its size, and nobody started it since
    pub stopped: bool,
    /// Somebody started it again, so Podnest does not stop it before this time
    pub runs_until: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MeasuredSpace {
    pub at: i64,
    pub total_bytes: u64,
    /// What all versions of the app that are still on the server wrote outside of its volumes
    pub container_bytes: u64,
    pub volumes: Vec<VolumeSpace>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VolumeSpace {
    pub id: String,
    /// Empty for those who may not see the volumes of the app
    pub name: Option<String>,
    pub bytes: u64,
}

/// The disk space that an app uses
///
/// Podnest counts about every 10 minutes, and only for apps for which a person asked for it. Images,
/// logs, folders of the server and volumes in the bin are not counted.
#[utoipa::path(get, path = "/services/{id}/disk", operation_id = "read_disk_space",
    params(("id" = String, Path)), responses((status = 200, body = DiskSpace)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DiskSpace> {
    let db = state.cx.db.read();
    let target = Found::find_active(db, &id).await?.target();
    caller.require("usage.read", &target)?;
    let names = caller.access.allows("volumes.read", &target);
    let watched = disk::of(db, &id).await?;
    let last = match watched {
        Some(_) => disk::measured(db, &id).await?.unwrap_or_default(),
        None => disk::Measured::default(),
    };
    // One that was deleted since the last count is left out, also of the sum.
    let mut volumes = Vec::new();
    for row in volumes::of(db, &id).await? {
        if row.kind == VolumeKind::Volume
            && let Some(bytes) = last.volumes.get(&row.id)
        {
            let name = names.then_some(row.name);
            volumes.push(VolumeSpace { id: row.id, name, bytes: *bytes });
        }
    }
    let container_bytes = last.container_bytes;
    let total_bytes =
        volumes.iter().fold(container_bytes, |sum, volume| sum.saturating_add(volume.bytes));
    Ok(Json(DiskSpace {
        watched,
        measured: last.at.map(|at| MeasuredSpace { at, total_bytes, container_bytes, volumes }),
        problem: last.problem,
        stopped: last.stopped,
        runs_until: last.runs_until,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedWatch {
    /// Empty stops measuring
    #[serde(deserialize_with = "Option::deserialize")]
    pub watched: Option<Watched>,
}

/// Measure the disk space of an app, and choose what happens at a size
///
/// This is not a hard limit: the app can write more between two counts. With `stop_app`, Podnest
/// stops the app when it reaches the size. Podnest never deletes its data because of this.
#[utoipa::path(put, path = "/services/{id}/disk", operation_id = "watch_disk_space",
    params(("id" = String, Path)), request_body = WantedWatch,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<WantedWatch>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, WatchDisk { service_id: id, watched: new.watched }).await
}
