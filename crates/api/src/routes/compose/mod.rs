//! Compose projects. Their env vars, domains and deploys are those of any other service.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        base_domains::Bases,
        compose::{
            ChangeCompose, CreateCompose, DeleteCompose, PartState, RestartCompose, ShowCompose,
            Shown, Stack, StackSettings, UsedVolume, Web, databases_in, page_addresses, volumes_in,
        },
        services::{BaseImage, BuildPlace, Found, SourceSpec, free_domain},
        swarm,
    },
};
use podnest_core::{Error, Secret};
use podnest_db::{entities::deploys, kinds::ServiceKind, sea_orm::EntityTrait};
use podnest_integrations::databases::Inside;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
};

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewCompose {
    pub environment_id: String,
    /// Empty means the server Podnest runs on
    pub server_id: Option<String>,
    pub name: String,
    /// The Compose file. Leave it out if it comes from Git
    #[schema(value_type = Option<String>)]
    pub compose: Option<Secret>,
    /// The Git repository with the Compose file
    pub source: Option<SourceSpec>,
    /// Where the file is in the repository. Empty means one of the usual names
    pub path: Option<String>,
    /// Files next to the Compose file, by path. `${NAME}` in them is filled in. With Git they are used
    /// together with those of the repository, in place of one with the same path
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, String>)]
    pub files: BTreeMap<String, Secret>,
    /// Values for `${NAME}`. They become secret env vars of the project
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, String>)]
    pub env: BTreeMap<String, Secret>,
    /// The pages visitors can open. Empty means the only one there is
    #[serde(default)]
    pub web: Vec<Web>,
    /// Opens the ports in the file on the server. Websites do not need it
    #[serde(default)]
    pub open_ports: bool,
    /// The folders of the server that the file may use, such as `/mnt/films`, or `/mnt/films:ro` to
    /// only read it. Only the owner of the install may allow them
    #[serde(default)]
    pub server_folders: Vec<String>,
    /// The connections to registries that its private images come from. Each image uses the one for
    /// its own registry
    #[serde(default)]
    pub registries: Vec<String>,
    /// The private images that its Dockerfiles may use
    #[serde(default)]
    pub base_images: Vec<BaseImage>,
    /// For each container without a limit of its own
    pub memory_mb: Option<u64>,
    /// How long a new version may take until it works
    pub timeout_seconds: Option<u32>,
}

/// What is left out stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditCompose {
    pub name: Option<String>,
    #[schema(value_type = Option<String>)]
    pub compose: Option<Secret>,
    pub source: Option<SourceSpec>,
    pub path: Option<String>,
    /// Replaces all of them
    #[schema(value_type = Option<BTreeMap<String, String>>)]
    pub files: Option<BTreeMap<String, Secret>>,
    pub web: Option<Vec<Web>>,
    pub open_ports: Option<bool>,
    /// Replaces all of them. A folder that is new in the file must be added here
    pub server_folders: Option<Vec<String>>,
    /// Replaces all of them
    pub registries: Option<Vec<String>>,
    /// Replaces all of them
    pub base_images: Option<Vec<BaseImage>>,
    /// Where its services with a `build` are built: `server` or `build_server`
    pub build_on: Option<BuildPlace>,
    pub memory_mb: Option<u64>,
    pub timeout_seconds: Option<u32>,
}

/// A service in the Compose file.
#[derive(Debug, Serialize, ToSchema)]
pub struct ComposeService {
    pub name: String,
    pub state: PartState,
    /// How it ended
    pub exit_code: Option<i64>,
    /// How often it was started again after a crash
    pub restarts: u32,
    /// Where visitors reach it, if it has a page
    pub url: Option<String>,
    /// The same for its other pages, if it has several
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more_urls: Vec<String>,
    /// The ports of its pages that visitors can open. A domain can lead to each
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

/// A database that a project brings itself.
#[derive(Debug, Serialize, ToSchema)]
pub struct ComposeDatabase {
    /// Its name in the Compose file
    pub name: String,
    /// Such as `PostgreSQL`
    pub engine: String,
}

/// A volume of a Compose project, in one of the services that use it
#[derive(Debug, Serialize, ToSchema)]
pub struct ComposeVolume {
    /// Its name in the Compose file
    pub name: String,
    /// The service in the file that uses it
    pub service: String,
    /// Where the service sees it, such as `/var/lib/postgresql/data`
    pub path: String,
    /// The service cannot write there
    pub read_only: bool,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(services))
        .read(routes!(databases))
        .read(routes!(volumes))
        .change::<CreateCompose>(routes!(create))
        .change::<ChangeCompose>(routes!(change))
        .change::<DeleteCompose>(routes!(delete))
        .change::<RestartCompose>(routes!(restart))
        .change::<ShowCompose>(routes!(show))
}

/// The services of a Compose project, and what each does now
///
/// Those of the live version, or of the saved file before the first deploy.
#[utoipa::path(get, path = "/compose/{id}/services", operation_id = "list_compose_services",
    params(("id" = String, Path)), responses((status = 200, body = Page<ComposeService>)))]
async fn services(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<ComposeService>> {
    let db = state.cx.db.read();
    let Found { service, place } = Found::find_active(db, &id).await?;
    caller.require("services.read", &place.target("service", &id))?;
    if !matches!(service.kind, ServiceKind::Compose | ServiceKind::Template) {
        return Err(Error::not_found("service").into());
    }
    let live = match &service.live_deploy_id {
        Some(live) => deploys::Entity::find_by_id(live).one(db).await.map_err(Error::from)?,
        None => None,
    };
    let is_live = live.is_some();
    let bases = Bases::load(db).await?;
    let domain =
        bases.of(&service).or(free_domain(state.config.apps_domain.as_deref(), &service.server_id));
    let settings = live.map_or(service.settings.0, |live| live.settings.0);
    let settings = StackSettings::read(&settings)?;
    let mut names = settings.names(&state.cx, &id)?;
    // Without an answer, the page still shows what there is.
    let now = match swarm::placed(db, &id).await? {
        Some(on) => state.engine.swarm(&on.servers, &id).await.map(|all| swarm::together(&all)),
        None => state.engine.compose(&service.server_id, &id).await,
    };
    if let Err(error) = &now {
        tracing::warn!("the state of {id} is not known: {error}");
    }
    if let Ok(now) = &now {
        // A new version may have more services while it starts.
        names.extend(now.iter().map(|part| part.name.clone()));
        names.sort();
        names.dedup();
    }
    let addresses = match domain.filter(|_| is_live) {
        Some(domain) => page_addresses(&service.slug, domain, &settings.web),
        None => Vec::new(),
    };
    // Each port once: a page can be there again for another domain.
    let urls = |name: &str| {
        let mut ports = BTreeSet::new();
        let own = settings.web.iter().zip(&addresses).filter(|(web, _)| web.service == name);
        let own = own.filter(|(web, _)| ports.insert(web.port));
        own.filter_map(|(_, host)| Some(format!("https://{}", host.as_ref()?))).collect::<Vec<_>>()
    };
    let ports = |name: &str| {
        let own = settings.web.iter().filter(|web| web.service == name);
        own.map(|web| web.port).collect::<BTreeSet<_>>().into_iter().collect()
    };
    let show = |name: String| {
        let mut urls = urls(&name).into_iter();
        let part = now.as_ref().map(|now| now.iter().find(|part| part.name == name));
        let part = part.map_err(|_| PartState::Unknown);
        ComposeService {
            url: urls.next(),
            more_urls: urls.collect(),
            ports: ports(&name),
            state: part
                .map_or_else(|state| state, |part| part.map_or(PartState::Stopped, |p| p.state)),
            exit_code: part.ok().flatten().and_then(|part| part.exit_code),
            restarts: part.ok().flatten().map_or(0, |part| part.restarts),
            name,
        }
    };
    Ok(Json(Page { items: names.into_iter().map(show).collect(), next: None }))
}

/// The databases in a Compose project that can be backed up on their own
///
/// Those of the live version with an official image of PostgreSQL, MySQL, MariaDB or MongoDB.
#[utoipa::path(get, path = "/compose/{id}/databases", operation_id = "list_compose_databases",
    params(("id" = String, Path)), responses((status = 200, body = Page<ComposeDatabase>)))]
async fn databases(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<ComposeDatabase>> {
    let db = state.cx.db.read();
    let Found { service, place } = Found::find_active(db, &id).await?;
    caller.require("services.read", &place.target("service", &id))?;
    if !matches!(service.kind, ServiceKind::Compose | ServiceKind::Template) {
        return Err(Error::not_found("service").into());
    }
    let found = databases_in(&state.cx, db, &service).await?.into_iter();
    let show =
        |(name, engine): (String, Inside)| ComposeDatabase { name, engine: engine.name().into() };
    Ok(Json(Page { items: found.map(show).collect(), next: None }))
}

/// The volumes of a Compose project, once for each service that uses one
///
/// Those of the live version, so there are none before the first deploy.
#[utoipa::path(get, path = "/compose/{id}/volumes", operation_id = "list_compose_volumes",
    params(("id" = String, Path)), responses((status = 200, body = Page<ComposeVolume>)))]
async fn volumes(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<ComposeVolume>> {
    let db = state.cx.db.read();
    let Found { service, place } = Found::find_active(db, &id).await?;
    caller.require("services.read", &place.target("service", &id))?;
    if !matches!(service.kind, ServiceKind::Compose | ServiceKind::Template) {
        return Err(Error::not_found("service").into());
    }
    let show = |UsedVolume { name, service, path, read_only }| ComposeVolume {
        name,
        service,
        path,
        read_only,
    };
    let items = volumes_in(&state.cx, db, &service).await?.into_iter().map(show).collect();
    Ok(Json(Page { items, next: None }))
}

/// Create a Compose project. It runs with its first deploy
#[utoipa::path(post, path = "/compose", operation_id = "create_compose",
    request_body = NewCompose, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewCompose>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let usual = StackSettings::default();
    let stack = Stack {
        compose: new.compose.unwrap_or_default(),
        env: new.env,
        files: new.files,
        web: new.web,
        path: new.path,
        open_ports: new.open_ports,
        server_folders: new.server_folders,
        registries: new.registries,
        base_images: new.base_images,
        memory_mb: new.memory_mb.unwrap_or(usual.memory_mb),
        timeout_seconds: new.timeout_seconds.unwrap_or(usual.timeout_seconds),
    };
    let mut action = CreateCompose::new(new.environment_id, new.name, stack);
    action.source = new.source;
    if let Some(server_id) = new.server_id {
        action.server_id = server_id;
    }
    caller.change(&state, plan, action).await
}

/// Restart one service of a Compose project without a deploy. The others keep running
#[utoipa::path(post, path = "/compose/{id}/services/{name}/restart",
    operation_id = "restart_compose_service",
    params(("id" = String, Path), ("name" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn restart(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, name)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RestartCompose { id, part: Some(name) }).await
}

/// Change a Compose project. The next deploy uses it
#[utoipa::path(patch, path = "/compose/{id}", operation_id = "change_compose",
    params(("id" = String, Path)), request_body = EditCompose,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditCompose>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = ChangeCompose::new(id);
    action.name = edit.name;
    action.compose = edit.compose;
    action.source = edit.source;
    action.path = edit.path;
    action.files = edit.files;
    action.web = edit.web;
    action.open_ports = edit.open_ports;
    action.server_folders = edit.server_folders;
    action.registries = edit.registries;
    action.base_images = edit.base_images;
    action.build_on = edit.build_on;
    action.memory_mb = edit.memory_mb;
    action.timeout_seconds = edit.timeout_seconds;
    caller.change(&state, plan, action).await
}

/// Move a Compose project to the bin. Its containers stop and its data stays
#[utoipa::path(delete, path = "/compose/{id}", operation_id = "delete_compose",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteCompose { id }).await
}

/// Show the pasted Compose file and its files, to edit them
///
/// They may hold passwords, so this is no plain read: it is written to the audit log.
#[utoipa::path(post, path = "/compose/{id}/show", operation_id = "show_compose",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Shown>)))]
async fn show(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Shown>, ApiError> {
    caller.change(&state, plan, ShowCompose { id }).await
}
