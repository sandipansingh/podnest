//! The folders of an app that stay.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind, Ref,
    areas::{
        services::Found,
        volumes::{
            self, AddServerFolder, ChangeVolume, CreateFile, CreateVolume, DeleteVolume,
            WriteConfigFile,
        },
    },
};
use podnest_core::{Error, Secret, secret::for_sealing};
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
    /// Only for a folder of the server: where it is there
    pub server_path: Option<String>,
    /// The app cannot write there
    pub read_only: bool,
    /// Who owns its files, such as `1000:1000`. Nothing if nobody chose it
    pub owner: Option<String>,
}

/// A small file, such as the configuration of a program
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewConfigFile {
    pub name: String,
    /// The whole path of the file in the app, such as `/etc/nginx/nginx.conf`
    pub mount_path: String,
    /// At most 256 KB
    #[schema(value_type = String)]
    pub content: Secret,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConfigFileContent {
    #[serde(with = "for_sealing")]
    #[schema(value_type = String)]
    pub content: Secret,
}

/// A folder of the server itself
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewServerFolder {
    pub name: String,
    /// The whole path on the server, such as `/mnt/films`
    pub server_path: String,
    /// The app cannot write there. On if it is left out
    #[serde(default = "yes")]
    pub read_only: bool,
    /// Where the app sees it
    pub mount_path: String,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewVolume {
    pub name: String,
    /// The folder in the app whose files have to stay, such as `/app/uploads`
    pub mount_path: String,
    /// The numbers of the user and the group that get its files, such as `1000:1000`. One number is
    /// both. Docker decides if it is left out
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditVolume {
    pub name: Option<String>,
    pub mount_path: Option<String>,
    /// As for a new volume. An empty text means that Podnest leaves the files alone
    pub owner: Option<String>,
}

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateVolume>(routes!(create))
        .change::<ChangeVolume>(routes!(change))
        .change::<DeleteVolume>(routes!(delete))
        .change::<CreateFile>(routes!(create_file))
        .read(routes!(read_file))
        .change::<WriteConfigFile>(routes!(write_file))
        .change::<AddServerFolder>(routes!(add_folder))
}

impl From<entities::volumes::Model> for Volume {
    fn from(row: entities::volumes::Model) -> Self {
        let folder = volumes::server_folder_of(&row);
        Self {
            read_only: match &folder {
                Some((_, read_only)) => *read_only,
                None => row.kind == VolumeKind::File,
            },
            server_path: folder.map(|(path, _)| path),
            owner: volumes::owner_text(&row),
            id: row.id,
            name: row.name,
            mount_path: row.mount_path,
            kind: row.kind,
        }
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
    let action = CreateVolume::new(id, new.name, new.mount_path).owned_by(new.owner);
    caller.change(&state, plan, action).await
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
    let action = ChangeVolume {
        service_id,
        id,
        name: edit.name,
        mount_path: edit.mount_path,
        owner: edit.owner,
    };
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

/// Give an app a small file that it can read, such as its configuration
#[utoipa::path(post, path = "/services/{id}/config-files", operation_id = "create_config_file",
    params(("id" = String, Path)), request_body = NewConfigFile,
    responses((status = 200, body = Changed<Id>)))]
async fn create_file(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewConfigFile>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateFile::new(id, new.name, new.mount_path, new.content)).await
}

/// The text of a config file, for people who may change it. It can hold passwords, so an AI cannot
/// read it
#[utoipa::path(get, path = "/services/{id}/config-files/{item}", operation_id = "read_config_file",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = ConfigFileContent)))]
async fn read_file(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<ConfigFileContent> {
    let db = state.cx.db.read();
    caller.require("volumes.update", &Found::find_active(db, &id).await?.target())?;
    if caller.actor.kind == ActorKind::Mcp {
        return Err(Error::Forbidden { permission: "volumes.update".into() }.into());
    }
    let mut rows = volumes::of(db, &id).await?.into_iter();
    let row = rows.find(|row| row.id == item && row.kind == VolumeKind::File);
    let row = row.ok_or_else(|| Error::not_found("file"))?;
    let content = volumes::file_content(&state.cx, db, &row.id).await?;
    Ok(Json(ConfigFileContent { content }))
}

/// Replace the text of a config file. The app gets it with the next deploy or restart
#[utoipa::path(put, path = "/services/{id}/config-files/{item}", operation_id = "write_config_file",
    params(("id" = String, Path), ("item" = String, Path)), request_body = ConfigFileContent,
    responses((status = 200, body = Changed<Id>)))]
async fn write_file(
    State(state): State<AppState>,
    caller: Caller,
    Path((service_id, id)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<ConfigFileContent>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, WriteConfigFile { service_id, id, content: new.content }).await
}

/// Give an app a folder of the server itself. Only the owner of the install can do this
#[utoipa::path(post, path = "/services/{id}/server-folders", operation_id = "add_server_folder",
    params(("id" = String, Path)), request_body = NewServerFolder,
    responses((status = 200, body = Changed<Id>)))]
async fn add_folder(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewServerFolder>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let NewServerFolder { name, server_path, read_only, mount_path } = new;
    let action = AddServerFolder::new(id, name, server_path, read_only, mount_path);
    caller.change(&state, plan, action).await
}
