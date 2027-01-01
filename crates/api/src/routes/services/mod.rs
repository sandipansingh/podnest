//! Services: apps, databases, Compose stacks and one-click services, with their settings.

mod domains;
mod logs;
mod missing_env;
pub mod trouble;
mod usage;
pub mod usage_history;
mod volumes;
mod wildcard;

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::{
        base_domains::Bases,
        compose::{
            ChangeCompose, DeleteCompose, RestartCompose, StackSettings, StartCompose, StopCompose,
        },
        databases::{
            DeleteDatabase, Overview, RestartDatabase, StartDatabase, StopDatabase, overviews,
        },
        deploys::{RestartApp, StartApp, StopApp, scopes, stopped_apps, went_back},
        domains::{
            ChangeDomain, ChangeParts, CheckAgain, CreateDomain, CreateRecords, DeleteDomain,
            GetCertificate, RemoveRecords, StopCertificate, SwitchDomain, UseAnyway,
        },
        env_vars::{ChangeEnvVar, CreateEnvVar, DeleteEnvVar, FromDatabase, FromStore, open},
        moves::{LastMove, MoveService as Move, last_move},
        services::{
            AppSettings, ChangeService, CreateService, DeleteService, Found, Reach, ShowDockerfile,
            ShownDockerfile, SourceSpec, free_domain,
        },
        spread,
        templates::{DeleteTemplateService, RenameTemplateService},
    },
};
use podnest_core::{Error, Secret, created_at_ms};
use podnest_db::{
    entities::{env_vars, services},
    kinds::{ScopeType, ServiceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use self::trouble::Trouble;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
    routes::databases::{self, DatabaseChoice, DatabaseOverview, MadeService},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Service {
    pub id: String,
    pub environment_id: String,
    pub project_id: String,
    pub server_id: String,
    /// The other servers that run a copy of an app
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies_on: Vec<String>,
    pub kind: ServiceKind,
    pub name: String,
    pub slug: String,
    /// The address that always shows the live deploy. Empty if visitors may not open
    /// it, and on another server, where it needs a domain of its own
    pub url: Option<String>,
    /// The address below the base domain of its project or environment, next to `url`
    pub base_url: Option<String>,
    /// Only for a database
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<DatabaseOverview>,
    /// For an app: `AppSettings`, with the defaults filled in. For a Compose project: `web`,
    /// `path`, `open_ports`, `server_folders`, `memory_mb` and `timeout_seconds`.
    pub settings: Value,
    pub source: Option<SourceSpec>,
    pub live_deploy_id: Option<String>,
    /// The version of a one-click service that is installed
    pub version: Option<String>,
    /// A person stopped it
    #[serde(default)]
    pub stopped: bool,
    /// Its live version crashes again and again
    #[serde(default)]
    pub crashing: bool,
    /// No server it runs on answers
    #[serde(default)]
    pub server_lost: bool,
    /// If set, new deploys do not go live by themselves. Only the very first one does, if it is not from
    /// a push.
    pub auto_deploy_paused_at: Option<i64>,
    /// Only while they are paused
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_deploy_paused_why: Option<PausedWhy>,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PausedWhy {
    /// Somebody went back to an earlier deploy.
    WentBack,
    /// It was added like this, because a push did not deploy it where it was imported from.
    FromTheStart,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewService {
    pub environment_id: String,
    /// Empty means the server Podnest runs on
    pub server_id: Option<String>,
    pub kind: ServiceKind,
    pub name: String,
    pub source: Option<SourceSpec>,
    /// Only for a database, and needed there
    pub database: Option<DatabaseChoice>,
    /// For an app: `AppSettings`. For a database: `image`, `memory_mb`,
    /// `cpu_milli` and `options`, which holds settings of its own program, such as
    /// `{"max_connections": "300"}`. What is left out has its default.
    #[schema(value_type = Option<AppSettings>)]
    pub settings: Option<BTreeMap<String, Value>>,
    /// The text of a Dockerfile, only for an app. It takes the place of a source: there are no
    /// files beside it. It is saved as a secret
    #[schema(value_type = Option<String>)]
    pub dockerfile: Option<Secret>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct EditService {
    pub name: Option<String>,
    pub source: Option<SourceSpec>,
    /// Only the ones to change. `null` puts one back to its default.
    #[schema(value_type = Option<Object>)]
    pub settings: Option<BTreeMap<String, Value>>,
    /// The text of a Dockerfile, only for an app. It takes the place of the source
    #[schema(value_type = Option<String>)]
    pub dockerfile: Option<Secret>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MoveService {
    pub server_id: String,
    /// How long the old server also serves the app, until its addresses lead to the new one. 24 if
    /// left out
    pub old_server_hours: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct WhichDockerfile {
    /// The version whose text to show. Empty means the one that the next deploy uses
    pub deploy_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EnvVar {
    pub id: String,
    pub name: String,
    /// Empty if it is secret
    pub value: Option<String>,
    /// Where the value is, if it is in a secret store
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<FromStore>,
    /// Where the value is, if it comes from a database
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<FromDatabase>,
    pub secret: bool,
    pub build_time: bool,
    pub scope_type: ScopeType,
    pub scope_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewEnvVar {
    pub name: String,
    /// Left out if it comes from a store or a database
    #[schema(value_type = Option<String>)]
    pub value: Option<Secret>,
    /// For a value that is read from a secret store at each deploy. It is always secret, and takes
    /// the permission to read the connection
    pub store: Option<FromStore>,
    /// For a part of the address of a database in the same environment, which is read at each deploy.
    /// Only for the service itself. Takes the permission to change the database
    pub database: Option<FromDatabase>,
    /// On by default. From a database, only the address and the password are secret
    pub secret: Option<bool>,
    /// On by default, but not from a database. The builds of a Compose project get all of them
    pub build_time: Option<bool>,
    /// The service by default. Its project or team shares the env var with all services in it
    pub scope_type: Option<ScopeType>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditEnvVar {
    #[schema(value_type = Option<String>)]
    pub value: Option<Secret>,
    /// Takes the place of the value, and a new value takes the place of it
    pub store: Option<FromStore>,
    /// The same, from a database
    pub database: Option<FromDatabase>,
    pub secret: Option<bool>,
    pub build_time: Option<bool>,
}

pub fn routes() -> Routes {
    volumes::add(Routes::new())
        .read(routes!(list))
        .read(routes!(read))
        .read(routes!(logs::logs))
        .read(routes!(usage::usage))
        .read(routes!(usage::history))
        .change::<CreateService>(routes!(create))
        .change::<ChangeService>(routes!(change))
        .change::<DeleteService>(routes!(delete))
        .change::<ShowDockerfile>(routes!(show_dockerfile))
        .change::<Move>(routes!(move_service))
        .read(routes!(read_move))
        .change::<RestartDatabase>(routes!(restart))
        .change::<StopDatabase>(routes!(stop))
        .change::<StartDatabase>(routes!(start))
        .read(routes!(list_env_vars))
        .read(routes!(read_env_var))
        .read(routes!(missing_env::read))
        .change::<CreateEnvVar>(routes!(create_env_var))
        .change::<ChangeEnvVar>(routes!(change_env_var))
        .change::<DeleteEnvVar>(routes!(delete_env_var))
        .read(routes!(domains::list))
        .read(routes!(wildcard::read))
        .read(routes!(domains::read))
        .change::<CreateDomain>(routes!(domains::create))
        .change::<ChangeDomain>(routes!(domains::change))
        .change::<SwitchDomain>(routes!(domains::switch))
        .change::<ChangeParts>(routes!(domains::change_parts))
        .change::<DeleteDomain>(routes!(domains::delete))
        .change::<CreateRecords>(routes!(domains::create_records))
        .change::<RemoveRecords>(routes!(domains::remove_records))
        .change::<GetCertificate>(routes!(domains::get_certificate))
        .change::<StopCertificate>(routes!(domains::stop_certificate))
        .change::<UseAnyway>(routes!(domains::use_anyway))
        .change::<CheckAgain>(routes!(domains::check_again))
}

impl Service {
    fn new(
        state: &AppState,
        found: Found,
        source: Option<SourceSpec>,
        database: Option<Overview>,
        stopped: &HashSet<String>,
        trouble: &Trouble,
        went_back: &HashSet<String>,
    ) -> Self {
        let Found { service, place } = found;
        let (crashing, server_lost) = (trouble.is_crashing(&service), trouble.is_lost(&service));
        // Those that are no app keep it in their settings.
        let is_stopped = stopped.contains(&service.id) || service.settings.0["stopped"] == true;
        let settings = match service.kind {
            ServiceKind::App => AppSettings::read(&service.settings.0).map(|all| all.shown()),
            // Without the sealed file.
            ServiceKind::Compose => StackSettings::read(&service.settings.0).map(|all| all.shown()),
            ServiceKind::Database | ServiceKind::Template => Ok(service.settings.0.clone()),
        };
        let domain = free_domain(state.config.apps_domain.as_deref(), &service.server_id);
        let why = if went_back.contains(&service.id) {
            PausedWhy::WentBack
        } else {
            PausedWhy::FromTheStart
        };
        Self {
            created_at: created_at_ms(&service.id).unwrap_or_default(),
            base_url: None,
            url: domain
                .filter(|_| service.kind != ServiceKind::Database)
                .filter(|_| Reach::of(&service) == Reach::Public)
                .map(|domain| format!("https://{}.{domain}", service.slug)),
            id: service.id,
            environment_id: service.environment_id,
            project_id: place.project.id,
            server_id: service.server_id,
            copies_on: Vec::new(),
            kind: service.kind,
            name: service.name,
            slug: service.slug,
            settings: settings.unwrap_or_default(),
            source,
            database: database.map(Into::into),
            live_deploy_id: service.live_deploy_id,
            version: service.version,
            stopped: is_stopped,
            crashing,
            server_lost,
            auto_deploy_paused_at: service.auto_deploy_paused_at,
            auto_deploy_paused_why: service.auto_deploy_paused_at.map(|_| why),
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
    let stopped = stopped_apps(db).await?;
    let all: Vec<_> = page.items.iter().map(|found| &found.service).collect();
    let mut databases = overviews(db, &all).await?;
    let trouble = Trouble::load(db, &all, state.cx.clock.now_ms()).await?;
    let back = went_back(db, all).await?;
    let bases = Bases::load(db).await?;
    let mut copies: HashMap<String, Vec<String>> = HashMap::new();
    for (service_id, server_id) in spread::all(db).await? {
        copies.entry(service_id).or_default().push(server_id);
    }
    let mut items = Vec::new();
    for found in page.items {
        let source = SourceSpec::find(db, &found.service.id).await?;
        let database = databases.remove(&found.service.id);
        let copies_on = copies.remove(&found.service.id).unwrap_or_default();
        let base_url = bases.address(&found.service).map(|host| format!("https://{host}"));
        let service = Service::new(&state, found, source, database, &stopped, &trouble, &back);
        items.push(Service { copies_on, base_url, ..service });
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
    let stopped = stopped_apps(db).await?;
    let database = overviews(db, &[&found.service]).await?.remove(&id);
    let trouble = Trouble::load(db, &[&found.service], state.cx.clock.now_ms()).await?;
    let back = went_back(db, [&found.service]).await?;
    let copies_on = spread::copies_of(db, &id).await?;
    let base_url = Bases::load(db).await?.address(&found.service);
    let base_url = base_url.map(|host| format!("https://{host}"));
    let service = Service::new(&state, found, source, database, &stopped, &trouble, &back);
    Ok(Json(Service { copies_on, base_url, ..service }))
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
    if new.dockerfile.is_some() && new.kind != ServiceKind::App {
        return Err(
            Error::invalid("dockerfile", "This is only for a service of the kind app.").into()
        );
    }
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
    action.dockerfile = new.dockerfile;
    if let Some(server_id) = new.server_id {
        action.server_id = server_id;
    }
    Ok(databases::made(caller.change(&state, plan, action).await?))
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
    let kind = kind_of(&state, &caller, &id).await?;
    if edit.dockerfile.is_some() && kind != ServiceKind::App {
        return Err(
            Error::invalid("dockerfile", "This is only for a service of the kind app.").into()
        );
    }
    if let Some(database) = databases::find(&state, &caller, &id).await? {
        return databases::change(&state, &caller, plan, &database, edit).await;
    }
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
    action.dockerfile = edit.dockerfile;
    caller.change(&state, plan, action).await
}

/// Show the pasted Dockerfile of an app, or the one that a version of it was made from
///
/// It may hold passwords, so this is no plain read: it is written to the audit log.
#[utoipa::path(post, path = "/services/{id}/dockerfile/show", operation_id = "show_dockerfile",
    params(("id" = String, Path)), request_body = WhichDockerfile,
    responses((status = 200, body = Changed<ShownDockerfile>)))]
async fn show_dockerfile(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(which): Body<WhichDockerfile>,
) -> Result<ChangeAnswer<ShownDockerfile>, ApiError> {
    caller.change(&state, plan, ShowDockerfile { id, deploy_id: which.deploy_id }).await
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

/// Move an app, a database or a Compose project to another server, with its data
#[utoipa::path(post, path = "/services/{id}/move", operation_id = "move_service",
    params(("id" = String, Path)), request_body = MoveService,
    responses((status = 200, body = Changed<Id>)))]
async fn move_service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(to): Body<MoveService>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = Move::new(id, to.server_id);
    if let Some(hours) = to.old_server_hours {
        action.old_server_hours = hours;
    }
    caller.change(&state, plan, action).await
}

/// Whether a service is moving to another server, or why its last move failed
#[utoipa::path(get, path = "/services/{id}/move", operation_id = "read_service_move",
    params(("id" = String, Path)), responses((status = 200, body = LastMove)))]
async fn read_move(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<LastMove> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    Ok(Json(last_move(db, &id).await?))
}

/// Whether it is a Compose project or a one-click service. The action checks who may change it.
async fn is_stack(state: &AppState, id: &str) -> podnest_core::Result<bool> {
    let service = services::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let kind = service.map(|service| service.kind);
    Ok(matches!(kind, Some(ServiceKind::Compose | ServiceKind::Template)))
}

/// Restart without a deploy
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
        return caller.change(&state, plan, RestartCompose::new(id)).await;
    }
    caller.change(&state, plan, RestartApp { id }).await
}

/// Stop. Its visitors see that it is stopped, until someone starts it or goes back to a version. A new version does not start it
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
    caller.change(&state, plan, StopApp { id }).await
}

/// Start again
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
    caller.change(&state, plan, StartApp { id }).await
}

impl EnvVar {
    fn new(state: &AppState, row: env_vars::Model) -> podnest_core::Result<Self> {
        let value = if row.secret { None } else { open(&state.cx, &row)? };
        let (store, database) = (FromStore::of(&row), FromDatabase::of(&row));
        Ok(Self {
            id: row.id,
            name: row.name,
            store,
            database,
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
    let elsewhere = new.store.is_some() || new.database.is_some();
    let value = match new.value {
        Some(value) => value,
        None if elsewhere => Secret::from(""),
        None => return Err(Error::invalid("value", "Enter a value.").into()),
    };
    let mut action = CreateEnvVar::new(wanted, scope_id, new.name, value);
    action.store = new.store;
    let is_secret = new.database.as_ref().is_none_or(|from| from.part.is_secret());
    action.secret = new.secret.unwrap_or(is_secret);
    action.build_time = new.build_time.unwrap_or(new.database.is_none());
    action.database = new.database;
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
    action.store = edit.store;
    action.database = edit.database;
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
