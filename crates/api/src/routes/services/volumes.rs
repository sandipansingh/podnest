//! The folders of an app that stay.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        services::Found,
        volumes::{self, ChangeVolume, CreateVolume, DeleteVolume},
    },
};
use podnest_core::Error;
use podnest_db::{entities, kinds::VolumeKind};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
};

/// A folder that stays when the app is deployed again
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Volume {
    pub id: String,
    pub name: String,
    /// Where the app sees it, such as `/app/uploads`
    pub mount_path: String,
    pub kind: VolumeKind,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewVolume {
    pub name: String,
    /// The folder in the app whose files have to stay, such as `/app/uploads`
    pub mount_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditVolume {
    pub name: Option<String>,
    pub mount_path: Option<String>,
}

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateVolume>(routes!(create))
        .change::<ChangeVolume>(routes!(change))
        .change::<DeleteVolume>(routes!(delete))
}

impl From<entities::volumes::Model> for Volume {
    fn from(row: entities::volumes::Model) -> Self {
        Self { id: row.id, name: row.name, mount_path: row.mount_path, kind: row.kind }
    }
}

async fn all(state: &AppState, caller: &Caller, service_id: &str) -> Result<Vec<Volume>, ApiError> {
    let db = state.cx.db.read();
    caller.require("volumes.read", &Found::find_active(db, service_id).await?.target())?;
    Ok(volumes::of(db, service_id).await?.into_iter().map(Volume::from).collect())
}

/// The volumes of a service
#[utoipa::path(get, path = "/services/{id}/volumes", operation_id = "list_volumes",
    params(("id" = String, Path)), responses((status = 200, body = Page<Volume>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<Volume>> {
    Ok(Json(Page { items: all(&state, &caller, &id).await?, next: None }))
}

/// One volume
#[utoipa::path(get, path = "/services/{id}/volumes/{item}", operation_id = "read_volume",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Volume)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<Volume> {
    let volume = all(&state, &caller, &id).await?.into_iter().find(|volume| volume.id == item);
    Ok(Json(volume.ok_or_else(|| Error::not_found("volume"))?))
}

/// Give an app a folder that stays. It gets it with the next deploy or restart
#[utoipa::path(post, path = "/services/{id}/volumes", operation_id = "create_volume",
    params(("id" = String, Path)), request_body = NewVolume,
    responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewVolume>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateVolume::new(id, new.name, new.mount_path)).await
}

/// Rename a volume, or show it to the app at another place
#[utoipa::path(patch, path = "/services/{id}/volumes/{item}", operation_id = "change_volume",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditVolume,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path((service_id, id)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditVolume>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = ChangeVolume { service_id, id, name: edit.name, mount_path: edit.mount_path };
    caller.change(&state, plan, action).await
}

/// Move a volume to the bin. Its files are deleted for good after 7 days
#[utoipa::path(delete, path = "/services/{id}/volumes/{item}", operation_id = "delete_volume",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((service_id, id)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteVolume { service_id, id }).await
}
