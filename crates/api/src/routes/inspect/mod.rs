//! Containers, images, volumes, files and terminals.

mod engine;
mod files;
mod terminal;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    inspect::{DeleteFile, WriteFile},
    services::Found,
};
use podnest_core::{Error, Result as CoreResult};
use podnest_db::{
    entities::{servers, services, volumes},
    kinds::VolumeKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Page, Places, Query, Routes};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(server_containers))
        .read(routes!(server_images))
        .read(routes!(service_containers))
        .read(routes!(service_volumes))
        .read(routes!(files::list))
        .read(routes!(files::content))
        .change::<WriteFile>(files::write_route())
        .change::<DeleteFile>(routes!(files::delete))
        .read(routes!(terminal::open))
}

/// What `engine` says about a container.
#[derive(Deserialize)]
struct Seen {
    id: String,
    name: String,
    image: String,
    running: bool,
    status: String,
    environment_id: String,
    service_id: Option<String>,
    compose_name: Option<String>,
    created_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub running: bool,
    /// In Docker's words, such as `Up 3 hours`
    pub status: String,
    pub environment_id: String,
    pub service_id: Option<String>,
    pub service_name: Option<String>,
    /// What the Compose file calls it, for a part of a Compose project
    pub compose_name: Option<String>,
    pub created_at: i64,
}

impl Container {
    fn new(seen: Seen, service_name: Option<String>) -> Self {
        Self {
            id: seen.id,
            name: seen.name,
            image: seen.image,
            running: seen.running,
            status: seen.status,
            environment_id: seen.environment_id,
            service_id: seen.service_id,
            service_name,
            compose_name: seen.compose_name,
            created_at: seen.created_at,
        }
    }
}

#[derive(Deserialize)]
struct SeenImage {
    id: String,
    names: Vec<String>,
    size_bytes: i64,
    created_at: i64,
    environments: BTreeMap<String, BTreeSet<String>>,
    service_ids: BTreeSet<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Image {
    pub id: String,
    pub names: Vec<String>,
    /// Images share parts, so all of them together take less
    pub size_bytes: i64,
    /// Whether one of your containers uses it
    pub in_use: bool,
    pub created_at: i64,
}

#[derive(Deserialize)]
struct SeenVolume {
    name: String,
    environment_id: String,
    size_bytes: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Volume {
    pub id: String,
    pub name: String,
    /// Where the app finds it
    pub mount_path: String,
    pub kind: VolumeKind,
    /// Only with `?sizes=true`, and only if it is known
    pub size_bytes: Option<i64>,
}

/// Every team may ask about a server that it can use. What it sees is only its own.
async fn usable_server(state: &AppState, caller: &Caller, id: &str) -> CoreResult<()> {
    let server = servers::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let teams = caller.access.team_ids();
    let usable = |server: servers::Model| match server.team_id {
        Some(team) => teams.into_iter().any(|own| *own == *team),
        None => true,
    };
    if server.is_some_and(usable) { Ok(()) } else { Err(Error::not_found("server")) }
}

/// The environments whose services the caller may see.
async fn own_environments(state: &AppState, caller: &Caller) -> CoreResult<Vec<String>> {
    let places = Places::load(state.cx.db.read(), &caller.access).await?;
    Ok(places.with(&caller.access, "services.read", "service"))
}

/// The containers of your projects on this server
#[utoipa::path(get, path = "/servers/{id}/containers", operation_id = "list_server_containers",
    params(("id" = String, Path)), responses((status = 200, body = Page<Container>)))]
async fn server_containers(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<Container>> {
    usable_server(&state, &caller, &id).await?;
    let own = own_environments(&state, &caller).await?;
    let address = engine::address(&id, "containers", &[])?;
    let mut all: Vec<Seen> = engine::read(&state.config.engine_socket, &address).await?;
    all.retain(|container| own.contains(&container.environment_id));
    let ids = all.iter().filter_map(|container| container.service_id.as_deref());
    let names = services::Entity::find().filter(services::Column::Id.is_in(ids));
    let names = names.all(state.cx.db.read()).await?;
    let names: HashMap<_, _> = names.into_iter().map(|row| (row.id, row.name)).collect();
    let items = all.into_iter().map(|seen| {
        let name = seen.service_id.as_ref().and_then(|id| names.get(id)).cloned();
        Container::new(seen, name)
    });
    Ok(Json(Page { items: items.collect(), next: None }))
}

/// The images of your projects on this server
#[utoipa::path(get, path = "/servers/{id}/images", operation_id = "list_server_images",
    params(("id" = String, Path)), responses((status = 200, body = Page<Image>)))]
async fn server_images(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<Image>> {
    usable_server(&state, &caller, &id).await?;
    let own = own_environments(&state, &caller).await?;
    let address = engine::address(&id, "images", &[])?;
    let all: Vec<SeenImage> = engine::read(&state.config.engine_socket, &address).await?;
    let built_for = all.iter().flat_map(|image| &image.service_ids);
    let services = services::Entity::find()
        .filter(services::Column::Id.is_in(built_for))
        .filter(services::Column::EnvironmentId.is_in(&own))
        .all(state.cx.db.read())
        .await?;
    let services: BTreeSet<_> = services.into_iter().map(|row| row.id).collect();
    let items = all.into_iter().filter_map(|image| {
        let mut used = image.environments.into_iter().filter(|(id, _)| own.contains(id)).peekable();
        let in_use = used.peek().is_some();
        let built = !image.service_ids.is_disjoint(&services);
        // Two teams can have the same image under their own names, so only those of the caller's own
        // containers and services are shown. An image without a name has its ID there.
        let mine = |name: &String| match name.strip_prefix("podnest-app/") {
            Some(name) => name.split(':').next().is_some_and(|id| services.contains(id)),
            None => false,
        };
        let shown = |name: &String| {
            !name.starts_with("sha256:") && (!name.starts_with("podnest-app/") || mine(name))
        };
        let names: BTreeSet<_> = used.flat_map(|(_, names)| names).filter(shown).collect();
        let names = names.into_iter().chain(image.names.into_iter().filter(mine));
        (in_use || built).then(|| Image {
            id: image.id,
            names: names.collect::<BTreeSet<_>>().into_iter().collect(),
            size_bytes: image.size_bytes,
            in_use,
            created_at: image.created_at,
        })
    });
    Ok(Json(Page { items: items.collect(), next: None }))
}

/// The containers of a service
#[utoipa::path(get, path = "/services/{id}/containers", operation_id = "list_service_containers",
    params(("id" = String, Path)), responses((status = 200, body = Page<Container>)))]
async fn service_containers(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<Container>> {
    let service = Found::find_active(state.cx.db.read(), &id).await?;
    caller.require("services.read", &service.target())?;
    let service = service.service;
    let address = engine::address(&service.server_id, "containers", &[])?;
    let mut all: Vec<Seen> = engine::read(&state.config.engine_socket, &address).await?;
    all.retain(|container| {
        container.service_id.as_ref() == Some(&service.id)
            && container.environment_id == service.environment_id
    });
    let items = all.into_iter().map(|seen| Container::new(seen, Some(service.name.clone())));
    Ok(Json(Page { items: items.collect(), next: None }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Sizes {
    /// Also count how much each one holds. It can take a while
    #[serde(default)]
    sizes: bool,
}

/// The volumes of a service
#[utoipa::path(get, path = "/services/{id}/volumes", operation_id = "list_volumes",
    params(("id" = String, Path), Sizes), responses((status = 200, body = Page<Volume>)))]
async fn service_volumes(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(Sizes { sizes }): Query<Sizes>,
) -> Answer<Page<Volume>> {
    let db = state.cx.db.read();
    let service = Found::find_active(db, &id).await?;
    caller.require("volumes.read", &service.target())?;
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&id))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::Id)
        .all(db)
        .await?;
    let mut known = HashMap::new();
    if sizes && !rows.is_empty() {
        let address = engine::address(&service.service.server_id, "volumes", &[])?;
        let all: Vec<SeenVolume> = engine::read(&state.config.engine_socket, &address).await?;
        let own = all.into_iter().filter(|it| it.environment_id == service.service.environment_id);
        known = own.filter_map(|it| Some((it.name, it.size_bytes?))).collect();
    }
    let items = rows.into_iter().map(|row| Volume {
        size_bytes: known.get(&row.id).copied(),
        id: row.id,
        name: row.name,
        mount_path: row.mount_path,
        kind: row.kind,
    });
    Ok(Json(Page { items: items.collect(), next: None }))
}
