//! Services: apps, databases, Compose stacks and one-click services, with their settings.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::{
    Ref, Target,
    areas::{
        compose::{
            ChangeCompose, DeleteCompose, RestartCompose, StackSettings, StartCompose, StopCompose,
        },
        databases::{DeleteDatabase, RestartDatabase, StartDatabase, StopDatabase},
        deploys::scopes,
        env_vars::{ChangeEnvVar, CreateEnvVar, DeleteEnvVar, open},
        services::{AppSettings, ChangeService, CreateService, DeleteService, Found, SourceSpec},
        templates::{DeleteTemplateService, RenameTemplateService},
    },
};
use podnest_core::{Error, LogLine, Secret, created_at_ms};
use podnest_db::{
    entities::{env_vars, services},
    kinds::{ScopeType, ServiceKind, VolumeKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::{self, Id},
    list::{Order, PageQuery},
    routes::databases::{self, DatabaseChoice, MadeService},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Service {
    pub id: String,
    pub environment_id: String,
    pub project_id: String,
    pub server_id: String,
    pub kind: ServiceKind,
    pub name: String,
    pub slug: String,
    /// The address that always shows the live deploy
    pub url: Option<String>,
    /// For an app: `AppSettings`, with the defaults filled in. For a Compose project: `web`,
    /// `path`, `open_ports`, `server_folders`, `memory_mb` and `timeout_seconds`.
    pub settings: Value,
    pub source: Option<SourceSpec>,
    pub live_deploy_id: Option<String>,
    /// The version of a one-click service that is installed
    pub version: Option<String>,
    /// Set after going back to an earlier deploy: new ones do not go live by themselves.
    pub auto_deploy_paused_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewService {
    pub environment_id: String,
    /// Empty means the server Podnest runs on
    pub server_id: Option<String>,
    pub kind: ServiceKind,
    pub name: String,
    pub source: Option<SourceSpec>,
    /// Only for a database, and needed there
    pub database: Option<DatabaseChoice>,
    /// For an app: `AppSettings`. For a database: `image`, `memory_mb` and `cpu_milli`. What is
    /// left out has its default.
    #[schema(value_type = Option<AppSettings>)]
    pub settings: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditService {
    pub name: Option<String>,
    pub source: Option<SourceSpec>,
    /// Only the ones to change. `null` puts one back to its default.
    #[schema(value_type = Option<Object>)]
    pub settings: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MoveService {
    pub server_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EnvVar {
    pub id: String,
    pub name: String,
    /// Empty if it is secret
    pub value: Option<String>,
    pub secret: bool,
    pub build_time: bool,
    pub scope_type: ScopeType,
    pub scope_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewEnvVar {
    pub name: String,
    #[schema(value_type = String)]
    pub value: Secret,
    /// On by default
    pub secret: Option<bool>,
    /// On by default
    pub build_time: Option<bool>,
    /// The service by default. Its project or team shares the env var with all services in it
    pub scope_type: Option<ScopeType>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditEnvVar {
    #[schema(value_type = Option<String>)]
    pub value: Option<Secret>,
    pub secret: Option<bool>,
    pub build_time: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Domain {
    pub id: String,
    pub host: String,
    pub path: String,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub certificate_id: Option<String>,
    pub headers: Value,
    pub access_rules: Value,
    pub status: String,
    /// What to add at the DNS provider
    pub dns_record: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDomain {
    pub host: String,
    pub path: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditDomain {
    pub path: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub certificate_id: Option<String>,
    pub headers: Option<Value>,
    pub access_rules: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Volume {
    pub id: String,
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewVolume {
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    /// Only for a file
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditVolume {
    pub name: Option<String>,
    pub mount_path: Option<String>,
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Cron {
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
    pub run_if_missed: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewCron {
    pub name: String,
    pub schedule: String,
    pub time_zone: Option<String>,
    pub command: String,
    pub run_if_missed: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditCron {
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub command: Option<String>,
    pub run_if_missed: Option<bool>,
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DeployHook {
    pub id: String,
    pub name: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeployHook {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MadeDeployHook {
    pub id: String,
    /// Shown only this once
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileEntry {
    pub path: String,
    pub folder: bool,
    pub size_bytes: i64,
    pub changed_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewFile {
    pub path: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Usage {
    pub at: i64,
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    pub net_in: i64,
    pub net_out: i64,
}

pub fn routes() -> Routes {
    let base = "/services/{id}";
    let at = |end: &str| format!("{base}{end}");
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateService>(routes!(create))
        .change::<ChangeService>(routes!(change))
        .change::<DeleteService>(routes!(delete))
        .change::<RestartDatabase>(routes!(restart))
        .change::<StopDatabase>(routes!(stop))
        .change::<StartDatabase>(routes!(start))
        .planned([
            later::change::<MoveService, Id>(Method::POST, &at("/move"), "Move to another server"),
            later::live::<LogLine>(&at("/logs"), "Log lines as they come"),
            later::list::<Usage>(&at("/usage"), "Memory, CPU, disk and network over time"),
            later::read::<serde_json::Value>(&at("/terminal"), "A terminal, as a WebSocket"),
        ])
        .read(routes!(list_env_vars))
        .read(routes!(read_env_var))
        .change::<CreateEnvVar>(routes!(create_env_var))
        .change::<ChangeEnvVar>(routes!(change_env_var))
        .change::<DeleteEnvVar>(routes!(delete_env_var))
        .planned(later::crud::<Domain, NewDomain, EditDomain>(&at("/domains"), "domains"))
        .planned(later::crud::<Volume, NewVolume, EditVolume>(&at("/volumes"), "volumes"))
        .planned(later::crud::<Cron, NewCron, EditCron>(&at("/crons"), "scheduled tasks"))
        .planned([
            later::list::<DeployHook>(&at("/deploy-hooks"), "Addresses that start a deploy"),
            later::change::<NewDeployHook, MadeDeployHook>(
                Method::POST,
                &at("/deploy-hooks"),
                "Create a deploy hook",
            ),
            later::act::<Id>(Method::DELETE, &at("/deploy-hooks/{item}"), "Delete a deploy hook"),
            later::list::<FileEntry>(&at("/files"), "Files in a folder of the service"),
            later::change::<NewFile, Id>(Method::POST, &at("/files"), "Upload a file"),
            later::act::<Id>(Method::DELETE, &at("/files"), "Delete a file"),
        ])
}

impl Service {
    fn new(state: &AppState, found: Found, source: Option<SourceSpec>) -> Self {
        let Found { service, place } = found;
        let settings = match service.kind {
            ServiceKind::App => AppSettings::read(&service.settings.0).map(|all| json!(all)),
            // Without the sealed file.
            ServiceKind::Compose => StackSettings::read(&service.settings.0).map(|all| all.shown()),
            ServiceKind::Database | ServiceKind::Template => Ok(service.settings.0.clone()),
        };
        let domain = state.config.apps_domain.as_ref();
        Self {
            created_at: created_at_ms(&service.id).unwrap_or_default(),
            url: domain
                .filter(|_| service.kind != ServiceKind::Database)
                .map(|domain| format!("https://{}.{domain}", service.slug)),
            id: service.id,
            environment_id: service.environment_id,
            project_id: place.project.id,
            server_id: service.server_id,
            kind: service.kind,
            name: service.name,
            slug: service.slug,
            settings: settings.unwrap_or_default(),
            source,
            live_deploy_id: service.live_deploy_id,
            version: service.version,
            auto_deploy_paused_at: service.auto_deploy_paused_at,
        }
    }
}

/// Only what is in one project or environment.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Within {
    project_id: Option<String>,
    environment_id: Option<String>,
}

/// Services you can see
#[utoipa::path(get, path = "/services", operation_id = "list_services",
    params(PageQuery, Within), responses((status = 200, body = Page<Service>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(within): Query<Within>,
) -> Answer<Page<Service>> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let mut ids = places.with(&caller.access, "services.read", "service");
    ids.retain(|id| {
        let project = places.get(id).map(|place| &place.project.id);
        within.environment_id.as_ref().is_none_or(|wanted| wanted == id)
            && within.project_id.as_ref().is_none_or(|wanted| Some(wanted) == project)
    });
    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids))
        .filter(services::Column::DeletedAt.is_null());
    let show = |service: services::Model| {
        let place = places.get(&service.environment_id)?.clone();
        Some(Found { service, place })
    };
    let id_of = |row: &services::Model| row.id.clone();
    let page = page.read(db, rows, services::Column::Id, Order::OldestFirst, id_of, show).await?;
    let mut items = Vec::new();
    for found in page.items {
        let source = SourceSpec::find(db, &found.service.id).await?;
        items.push(Service::new(&state, found, source));
    }
    Ok(Json(Page { items, next: page.next }))
}

/// One service
#[utoipa::path(get, path = "/services/{id}", operation_id = "read_service",
    params(("id" = String, Path)), responses((status = 200, body = Service)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Service> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let source = SourceSpec::find(db, &id).await?;
    Ok(Json(Service::new(&state, found, source)))
}

/// Create a service. Only apps and databases for now
#[utoipa::path(post, path = "/services", operation_id = "create_service",
    request_body = NewService, responses((status = 200, body = Changed<MadeService>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewService>,
) -> Result<ChangeAnswer<MadeService>, ApiError> {
    if new.kind == ServiceKind::Database {
        return databases::create(&state, &caller, plan, new).await;
    }
    if new.database.is_some() {
        let message = "This is only for a service of the kind database.";
        return Err(Error::invalid("database", message).into());
    }
    let mut action = CreateService::new(new.environment_id, new.kind, new.name);
    action.source = new.source;
    action.settings = new.settings.unwrap_or_default();
    if let Some(server_id) = new.server_id {
        action.server_id = server_id;
    }
    Ok(databases::made(caller.change(&state, plan, action).await?, None))
}

/// Which action fits a service. Whoever may not see it gets the same answer as for one that does not
/// exist, whatever kind it is.
async fn kind_of(state: &AppState, caller: &Caller, id: &str) -> Result<ServiceKind, ApiError> {
    let found = Found::find_active(state.cx.db.read(), id).await?;
    caller.require("services.read", &found.target())?;
    Ok(found.service.kind)
}

/// Change a service. The next deploy uses it
#[utoipa::path(patch, path = "/services/{id}", operation_id = "change_service",
    params(("id" = String, Path)), request_body = EditService,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditService>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if let Some(database) = databases::find(&state, &caller, &id).await? {
        return databases::change(&state, &caller, plan, &database, edit).await;
    }
    let kind = kind_of(&state, &caller, &id).await?;
    if matches!(kind, ServiceKind::Compose | ServiceKind::Template) {
        if edit.source.is_some() || edit.settings.is_some() {
            let message = "Only the name of this service can be changed here.";
            return Err(Error::invalid("settings", message).into());
        }
        if kind == ServiceKind::Template {
            let name = edit.name.unwrap_or_default();
            return caller.change(&state, plan, RenameTemplateService { id, name }).await;
        }
        let mut action = ChangeCompose::new(id);
        action.name = edit.name;
        return caller.change(&state, plan, action).await;
    }
    let mut action = ChangeService::new(id);
    action.name = edit.name;
    action.source = edit.source;
    action.settings = edit.settings.unwrap_or_default();
    caller.change(&state, plan, action).await
}

/// Move a service to the bin
#[utoipa::path(delete, path = "/services/{id}", operation_id = "delete_service",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    match kind_of(&state, &caller, &id).await? {
        ServiceKind::App => caller.change(&state, plan, DeleteService { id }).await,
        ServiceKind::Database => caller.change(&state, plan, DeleteDatabase { id }).await,
        ServiceKind::Compose => caller.change(&state, plan, DeleteCompose { id }).await,
        ServiceKind::Template => caller.change(&state, plan, DeleteTemplateService { id }).await,
    }
}

/// Whether it is a Compose project or a one-click service. The action checks who may change it.
async fn is_stack(state: &AppState, id: &str) -> podnest_core::Result<bool> {
    let service = services::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let kind = service.map(|service| service.kind);
    Ok(matches!(kind, Some(ServiceKind::Compose | ServiceKind::Template)))
}

/// Restart without a deploy. Not for apps yet
#[utoipa::path(post, path = "/services/{id}/restart", operation_id = "restart_service",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn restart(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if databases::find(&state, &caller, &id).await?.is_some() {
        return caller.change(&state, plan, RestartDatabase { id }).await;
    }
    if is_stack(&state, &id).await? {
        return caller.change(&state, plan, RestartCompose { id }).await;
    }
    Err(Error::NotBuiltYet.into())
}

/// Stop. Not for apps yet
#[utoipa::path(post, path = "/services/{id}/stop", operation_id = "stop_service",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn stop(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if databases::find(&state, &caller, &id).await?.is_some() {
        return caller.change(&state, plan, StopDatabase { id }).await;
    }
    if is_stack(&state, &id).await? {
        return caller.change(&state, plan, StopCompose { id }).await;
    }
    Err(Error::NotBuiltYet.into())
}

/// Start again. Not for apps yet
#[utoipa::path(post, path = "/services/{id}/start", operation_id = "start_service",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn start(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if databases::find(&state, &caller, &id).await?.is_some() {
        return caller.change(&state, plan, StartDatabase { id }).await;
    }
    if is_stack(&state, &id).await? {
        return caller.change(&state, plan, StartCompose { id }).await;
    }
    Err(Error::NotBuiltYet.into())
}

impl EnvVar {
    fn new(state: &AppState, row: env_vars::Model) -> podnest_core::Result<Self> {
        let value = if row.secret { None } else { Some(open(&state.cx, &row)?) };
        Ok(Self {
            id: row.id,
            name: row.name,
            value: value.map(|value| value.expose().to_owned()),
            secret: row.secret,
            build_time: row.build_time,
            scope_type: row.scope_type,
            scope_id: row.scope_id,
        })
    }
}

/// The env vars that this service gets and the caller may read, by name.
async fn env_vars_of(
    state: &AppState,
    caller: &Caller,
    service_id: &str,
) -> podnest_core::Result<Vec<env_vars::Model>> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, service_id).await?;
    let target = found.place.target("env var", "");
    caller.require("env_vars.read", &Target { id: None, ..target })?;
    let mut all = Vec::new();
    for (scope_type, scope_id) in scopes(&found) {
        let rows = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(scope_id))
            .all(db)
            .await?;
        all.extend(rows);
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(all)
}

/// Env vars of a service, with the ones it gets from its environment, project and team
///
/// If a name is there several times, the nearest one counts.
#[utoipa::path(get, path = "/services/{id}/env-vars", operation_id = "list_env_vars",
    params(("id" = String, Path)), responses((status = 200, body = Page<EnvVar>)))]
async fn list_env_vars(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<EnvVar>> {
    let rows = env_vars_of(&state, &caller, &id).await?;
    let items = rows.into_iter().map(|row| EnvVar::new(&state, row)).collect::<Result<_, _>>()?;
    Ok(Json(Page { items, next: None }))
}

/// One env var
#[utoipa::path(get, path = "/services/{id}/env-vars/{item}", operation_id = "read_env_var",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = EnvVar)))]
async fn read_env_var(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<EnvVar> {
    let rows = env_vars_of(&state, &caller, &id).await?;
    let row = rows.into_iter().find(|row| row.id == item);
    Ok(Json(EnvVar::new(&state, row.ok_or_else(|| Error::not_found("env var"))?)?))
}

/// Set a new env var. The next deploy uses it
#[utoipa::path(post, path = "/services/{id}/env-vars", operation_id = "create_env_var",
    params(("id" = String, Path)), request_body = NewEnvVar,
    responses((status = 200, body = Changed<Id>)))]
async fn create_env_var(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewEnvVar>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    let wanted = new.scope_type.unwrap_or(ScopeType::Service);
    let scope_id = scopes(&found).into_iter().find(|(kind, _)| *kind == wanted);
    let scope_id = scope_id.map(|(_, id)| id.to_owned()).unwrap_or(id);
    let mut action = CreateEnvVar::new(wanted, scope_id, new.name, new.value);
    action.secret = new.secret.unwrap_or(true);
    action.build_time = new.build_time.unwrap_or(true);
    caller.change(&state, plan, action).await
}

/// Change an env var
#[utoipa::path(patch, path = "/services/{id}/env-vars/{item}", operation_id = "change_env_var",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditEnvVar,
    responses((status = 200, body = Changed<Id>)))]
async fn change_env_var(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditEnvVar>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = ChangeEnvVar::new(item);
    action.value = edit.value;
    action.secret = edit.secret;
    action.build_time = edit.build_time;
    caller.change(&state, plan, action).await
}

/// Delete an env var
#[utoipa::path(delete, path = "/services/{id}/env-vars/{item}", operation_id = "delete_env_var",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete_env_var(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteEnvVar { id: item }).await
}
