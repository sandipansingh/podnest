//! What only databases have. Creating one is `POST /services` with the kind `database`.

mod tunnel;

use axum::{
    Json,
    extract::{Path, State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection},
    http::{HeaderMap, header},
    response::Response,
};
use podnest_actions::{
    Access, ActorKind, LOCAL_SERVER, Ref, Target,
    areas::{
        databases::{
            self, ChangeDatabase, ConnectApp, CreateDatabase, EmptyDatabase, GoBackToVersion,
            Limits, NewDatabase, OpenTunnel, RenewCertificate, SetPassword, SetPublicAccess,
            UpgradeDatabase,
        },
        env_vars::{ConnectDatabase, DatabasePart, DisconnectDatabase},
        services::Found,
    },
};
use podnest_core::{Error, Result as CoreResult, Secret};
use podnest_db::{
    entities::sessions,
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    answer,
    later::Id,
    routes::services::{EditService, NewService},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(engines))
        .read(routes!(connection))
        .read(routes!(open_tunnel))
        .change::<SetPassword>(routes!(set_password))
        .change::<SetPublicAccess>(routes!(set_public_access))
        .change::<RenewCertificate>(routes!(renew_certificate))
        .change::<ConnectApp>(routes!(connect_app))
        .read(routes!(versions))
        .change::<UpgradeDatabase>(routes!(update_version))
        .change::<GoBackToVersion>(routes!(go_back))
        .change::<EmptyDatabase>(routes!(empty))
        .change::<ConnectDatabase>(routes!(connect_database))
        .change::<DisconnectDatabase>(routes!(disconnect_database))
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseConnection {
    pub engine: String,
    pub version: String,
    pub username: Option<String>,
    pub database_name: Option<String>,
    /// For apps in the same environment
    pub host: String,
    pub port: i64,
    /// Empty while it is closed to the internet
    pub public_host: Option<String>,
    pub public_port: Option<i64>,
    /// Whether programs on the internet can connect with TLS
    pub tls: bool,
    /// False if a program outside can also connect without TLS. Then set TLS in every such program,
    /// or its connection is not encrypted
    pub tls_only: bool,
    /// With this file, a program can check that it talks to this database, such as with
    /// `sslmode=verify-full` and `sslrootcert` for PostgreSQL. Empty if it is closed, or open without
    /// TLS
    pub certificate: Option<String>,
    /// The IP addresses and ranges that can connect from outside. Empty means everybody
    pub allowed_addresses: Vec<String>,
    /// The addresses that the certificate is good for. If a program uses another one, it can only
    /// check who signed it, such as with `sslmode=verify-ca`
    pub certificate_names: Vec<String>,
    /// Holds the word PASSWORD in place of the password
    pub url_without_password: String,
    /// Whether it is a file, such as SQLite. Apps then get its folder, and `host` and `port` are
    /// empty and 0
    pub is_file: bool,
    /// The apps that have its folder
    pub folders: Vec<DatabaseFolder>,
    /// The env vars that an app can get from it, each with the name that most programs look for. The
    /// whole address comes first. Empty for a file
    pub variables: Vec<DatabaseVariable>,
    /// The apps that are connected to it. Empty if you may not read env vars
    pub apps: Vec<ConnectedApp>,
}

/// An env var that an app gets from a database
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseVariable {
    pub name: String,
    pub part: DatabasePart,
}

/// An app that gets env vars from a database
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConnectedApp {
    pub service_id: String,
    pub app: String,
    /// The names of its env vars
    pub env_vars: Vec<String>,
}

/// An app that has the folder of a database that is a file
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseFolder {
    /// The ID of the app's volume. Delete that to take the folder away
    pub volume_id: String,
    pub service_id: String,
    pub app: String,
    pub mount_path: String,
    /// The file as the app sees it, such as `/data/app.db`
    pub file: String,
}

/// A kind of database that this install offers
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EngineChoice {
    pub id: String,
    pub name: String,
    /// Whether it is a file that apps get as a folder, and not a server. It then has no password, no
    /// public access and no "stop"
    pub is_file: bool,
    /// The default first
    pub versions: Vec<String>,
    /// Whether it can encrypt connections from the internet
    pub tls: bool,
    /// Whether it then refuses a program that does not use TLS
    pub tls_only: bool,
    pub least_memory_mb: i64,
    /// Whether you can change settings of its own program with `options`
    pub has_options: bool,
    /// False if this kind has no users
    pub has_username: bool,
    /// False if this kind has no named databases
    pub has_database_name: bool,
    pub experimental: bool,
}

/// The kinds of databases you can create
#[utoipa::path(get, path = "/databases/engines", operation_id = "list_database_engines",
    responses((status = 200, body = Page<EngineChoice>)))]
async fn engines(_: Caller) -> Answer<Page<EngineChoice>> {
    let items = databases::kinds()?.into_iter().map(|kind| EngineChoice {
        id: kind.id.into(),
        name: kind.name.into(),
        is_file: kind.is_file,
        versions: kind.versions.iter().map(|&version| version.into()).collect(),
        tls: kind.tls,
        tls_only: kind.tls_only,
        least_memory_mb: kind.least_memory_mb.cast_signed(),
        has_options: kind.has_options,
        has_username: kind.has_username,
        has_database_name: kind.has_database_name,
        experimental: kind.experimental,
    });
    Ok(Json(Page { items: items.collect(), next: None }))
}

/// How a database is
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseState {
    /// Podnest is still making a change to it
    Starting,
    /// Its image is not on the server yet, so it takes longer
    Downloading,
    /// Its data goes into another version. It runs for most of that time
    Updating,
    Running,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseOverview {
    pub engine: String,
    /// True if it is a file that apps open themselves, such as SQLite
    pub is_file: bool,
    pub engine_name: String,
    pub version: String,
    pub state: DatabaseState,
    /// Why the last change failed. After an update that failed, the version from before goes on
    pub problem: Option<String>,
    /// Set if its data is not in its volume, so it would be lost with its container. Podnest then
    /// refuses changes to it. Make a backup, and restore it into a new database
    pub misplaced: Option<MisplacedData>,
}

/// An image that keeps the data in another folder than the version that is set
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MisplacedData {
    /// The main version that the new database needs. Empty if the image does not say it
    pub version: Option<String>,
}

impl From<databases::Overview> for DatabaseOverview {
    fn from(found: databases::Overview) -> Self {
        let state = match found.state {
            databases::State::Starting => DatabaseState::Starting,
            databases::State::Downloading => DatabaseState::Downloading,
            databases::State::Updating => DatabaseState::Updating,
            databases::State::Running => DatabaseState::Running,
            databases::State::Stopped => DatabaseState::Stopped,
            databases::State::Failed => DatabaseState::Failed,
        };
        Self {
            engine: found.engine,
            is_file: found.is_file,
            engine_name: found.engine_name,
            version: found.version,
            state,
            problem: found.problem,
            misplaced: found.misplaced.map(|found| MisplacedData { version: found.version }),
        }
    }
}

/// How to connect
#[utoipa::path(get, path = "/databases/{id}/connection", operation_id = "read_connection",
    params(("id" = String, Path)), responses((status = 200, body = DatabaseConnection)))]
async fn connection(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DatabaseConnection> {
    let (target, found) = databases::connection(state.cx.db.read(), &id).await?;
    caller.require("databases.read", &target)?;
    let sees_apps = caller.access.allows("env_vars.read", &Target { id: None, ..target.clone() });
    let public_host = found
        .public_port
        .and_then(|_| found.server_host.or_else(|| state.config.dashboard_domain.clone()));
    Ok(Json(DatabaseConnection {
        engine: found.engine,
        version: found.version,
        username: found.username,
        database_name: found.database_name,
        host: if found.is_file { String::new() } else { found.host },
        is_file: found.is_file,
        folders: found
            .folders
            .into_iter()
            .map(|folder| DatabaseFolder {
                volume_id: folder.id,
                service_id: folder.service_id,
                app: folder.app,
                mount_path: folder.mount_path,
                file: folder.file,
            })
            .collect(),
        variables: found
            .variables
            .into_iter()
            .map(|variable| DatabaseVariable { name: variable.name, part: variable.part })
            .collect(),
        apps: found
            .apps
            .into_iter()
            .filter(|_| sees_apps)
            .map(|app| ConnectedApp {
                service_id: app.service_id,
                app: app.app,
                env_vars: app.env_vars,
            })
            .collect(),
        port: found.port.into(),
        public_host,
        public_port: found.public_port,
        tls: found.tls,
        tls_only: found.tls_only,
        certificate: found.certificate,
        allowed_addresses: found.allowed,
        certificate_names: found.certificate_names,
        url_without_password: found.url_without_password,
    }))
}

/// Connect to it from your own computer, as a WebSocket
///
/// One WebSocket is one connection to the database, and carries its bytes in binary messages. The
/// database still asks for its password. An AI cannot use this. It closes within a minute after you lose
/// access to the database.
#[utoipa::path(get, path = "/databases/{id}/tunnel", operation_id = "open_database_tunnel",
    params(("id" = String, Path)), responses((status = 101, description = "Connected")))]
async fn open_tunnel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let (target, found) = databases::connection(state.cx.db.read(), &id).await?;
    caller.require("databases.update", &target)?;
    // Nobody approves a GET. And a browser sends the session cookie also when another website on
    // the same domain opens a WebSocket, but then it always says so.
    if caller.actor.kind == ActorKind::Mcp || headers.contains_key(header::ORIGIN) {
        let message = "Only the podnest command line tool can open this, not an AI or a website.";
        return Ok(answer::error(403, "forbidden", message, None));
    }
    if found.is_file {
        let message = "This database is a file, so there is nothing to connect to.";
        return Err(Error::conflict(message).into());
    }
    let upgrade = upgrade.map_err(|_| Error::invalid("", "This address needs a WebSocket."))?;

    let environment_id = target.environment_id.unwrap_or_default();
    let path = format!(
        "/servers/{}/databases/{id}/tunnel?name={}&environment_id={environment_id}&port={}",
        found.server_id, found.host, found.port
    );
    let database = tunnel::connect(&state.config.engine_socket, &path).await?;
    let record = OpenTunnel { id: id.clone() };
    if !record.is_recorded(&state.cx, &caller.actor).await? {
        podnest_actions::run(&state.cx, &caller.actor, record).await?;
    }
    Ok(upgrade.max_message_size(tunnel::LARGEST_MESSAGE).on_upgrade(async move |socket| {
        tunnel::carry(socket, database, || may_stay(&state, &caller, &id)).await;
    }))
}

/// Whether the owner of an open tunnel may still have it.
async fn may_stay(state: &AppState, caller: &Caller, id: &str) -> CoreResult<bool> {
    let (db, now) = (state.cx.db.read(), state.cx.clock.now_ms());
    if let Some(session) = &caller.session_id {
        let session = sessions::Entity::find_by_id(session)
            .filter(sessions::Column::ExpiresAt.gt(now))
            .one(db)
            .await?;
        if session.is_none() {
            return Ok(false);
        }
    }
    let access = Access::load(db, &caller.actor, now).await?;
    let (target, _) = databases::connection(db, id).await?;
    Ok(access.is_active() && access.allows("databases.update", &target))
}

#[derive(Deserialize, ToSchema)]
pub struct NewPassword {
    /// Empty makes a random one
    #[schema(value_type = Option<String>)]
    pub password: Option<Secret>,
}

/// Change the password
#[utoipa::path(post, path = "/databases/{id}/password", operation_id = "set_database_password",
    params(("id" = String, Path)), request_body = NewPassword,
    responses((status = 200, body = Changed<MadeService>)))]
async fn set_password(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPassword>,
) -> Result<ChangeAnswer<MadeService>, ApiError> {
    let random = new.password.is_none();
    let action = SetPassword::new(id, new.password)?;
    let password = action.password().clone();
    with_password(&state, caller.change(&state, plan, action).await?, password, random).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicAccess {
    pub enabled: bool,
    /// From 1024 to 65535. The one it has, or a free one, by default
    pub port: Option<i64>,
    /// On by default, if this kind of database can
    pub tls: Option<bool>,
    /// Only these IP addresses and ranges can connect from outside, such as `203.0.113.7` and
    /// `2001:db8::/32`. An empty list lets everybody in. Without the list, it stays as it is.
    /// To change it, or to open a database that has one, you also need the permission
    /// `servers.database_addresses` of the first team
    pub allowed_addresses: Option<Vec<String>>,
}

/// Open it to the internet, or close it
///
/// The database restarts.
#[utoipa::path(post, path = "/databases/{id}/public-access",
    operation_id = "set_database_public_access", params(("id" = String, Path)),
    request_body = PublicAccess, responses((status = 200, body = Changed<Id>)))]
async fn set_public_access(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<PublicAccess>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let PublicAccess { enabled, port, tls, allowed_addresses: allowed } = new;
    let dashboard = state.config.dashboard_domain.clone();
    caller
        .change(&state, plan, SetPublicAccess { id, enabled, port, tls, dashboard, allowed })
        .await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDatabaseCertificate {
    /// A domain or an IP address that programs use, in addition to the one that Podnest shows
    pub address: Option<String>,
}

/// Make a new certificate for a database that is open to the internet
///
/// For one that is older than the address of the server, or if programs use another address. Programs
/// that check the old one need the new one. The database restarts.
#[utoipa::path(post, path = "/databases/{id}/certificate",
    operation_id = "renew_database_certificate", params(("id" = String, Path)),
    request_body = NewDatabaseCertificate, responses((status = 200, body = Changed<Id>)))]
async fn renew_certificate(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(NewDatabaseCertificate { address }): Body<NewDatabaseCertificate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let dashboard = state.config.dashboard_domain.clone();
    caller.change(&state, plan, RenewCertificate { id, address, dashboard }).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDatabaseFolder {
    /// The app. It must be in the same environment and on the same server
    pub service_id: String,
    /// Where the app sees the folder. `/data` by default
    pub mount_path: Option<String>,
}

/// Give an app the folder of a database that is a file, such as SQLite
///
/// The app gets it with its next deploy or restart. To take it away, delete the app's volume.
#[utoipa::path(post, path = "/databases/{id}/folders", operation_id = "connect_app_to_database",
    params(("id" = String, Path)), request_body = NewDatabaseFolder,
    responses((status = 200, body = Changed<Id>)))]
async fn connect_app(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDatabaseFolder>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ConnectApp::new(id, new.service_id, new.mount_path)).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseVersions {
    pub version: String,
    /// The newer ones that you can update to, the recommended one first
    pub newer: Vec<String>,
    /// What the database was before its last update, or before it was emptied. Empty after 7 days
    pub way_back: Option<DatabaseWayBack>,
}

/// The version and the data from right before an update, or before the database was emptied
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseWayBack {
    pub volume_id: String,
    pub version: String,
    /// Its own image, if it had one
    pub image: Option<String>,
    /// When that was. What was saved later is not in it
    pub since: i64,
    /// When it is gone
    pub until: i64,
}

/// The versions that a database can change to
#[utoipa::path(get, path = "/databases/{id}/versions", operation_id = "read_database_versions",
    params(("id" = String, Path)), responses((status = 200, body = DatabaseVersions)))]
async fn versions(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DatabaseVersions> {
    let db = state.cx.db.read();
    let found = databases::versions(db, &id).await?;
    caller.require("databases.read", &found.target)?;
    Ok(Json(DatabaseVersions {
        version: found.version,
        newer: found.newer.into_iter().map(Into::into).collect(),
        way_back: found.way_back.map(|back| DatabaseWayBack {
            volume_id: back.volume_id,
            version: back.version,
            image: back.image,
            since: back.since,
            until: back.until,
        }),
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDatabaseVersion {
    pub version: String,
    /// Your own image in place of the official one. It must be made for the new version
    pub image: Option<String>,
    /// The backup place that keeps a copy of the data from before
    pub store_id: String,
}

/// Update a database to a newer version
///
/// Podnest makes a backup and tries it with the new version first, while the database runs. Then the
/// database is offline until its data is copied. If anything fails, the old version goes on. For 7
/// days you can go back.
#[utoipa::path(post, path = "/databases/{id}/version", operation_id = "update_database_version",
    params(("id" = String, Path)), request_body = NewDatabaseVersion,
    responses((status = 200, body = Changed<Id>)))]
async fn update_version(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDatabaseVersion>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = UpgradeDatabase::new(id, new.version, new.image, new.store_id);
    caller.change(&state, plan, action).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseGoBack {
    /// The one in `way_back`
    pub volume_id: String,
}

/// Go back to the version and the data from before an update, or from before it was emptied
///
/// What was saved since then is not in it. Podnest keeps that for 7 days, so you can change your mind.
#[utoipa::path(post, path = "/databases/{id}/go-back", operation_id = "go_back_to_database_version",
    params(("id" = String, Path)), request_body = DatabaseGoBack,
    responses((status = 200, body = Changed<Id>)))]
async fn go_back(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(DatabaseGoBack { volume_id }): Body<DatabaseGoBack>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, GoBackToVersion { id, volume_id }).await
}

/// Empty a database
///
/// It starts again without any data. Its address, password, version and settings stay, and so do its
/// backups. For 7 days you can go back to the data from before.
#[utoipa::path(post, path = "/databases/{id}/empty", operation_id = "empty_database",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn empty(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, EmptyDatabase::new(id)).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewAppConnection {
    /// The app or Compose project. It must be in the same environment and on the same server
    pub service_id: String,
    /// The whole address under the usual name by default, such as `DATABASE_URL`
    pub variables: Option<Vec<DatabaseVariable>>,
    /// Whether its builds get them too. Off by default. The builds of a Compose project always do
    pub build_time: Option<bool>,
}

/// Connect an app to a database
///
/// The app gets the address and the password as env vars with its next deploy, without anybody
/// copying them. After a change of the password, the next deploy or restart uses the new one. Takes
/// the permission to change the database, and to add env vars to the app.
#[utoipa::path(post, path = "/databases/{id}/apps", operation_id = "connect_database",
    params(("id" = String, Path)), request_body = NewAppConnection,
    responses((status = 200, body = Changed<Id>)))]
async fn connect_database(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewAppConnection>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let variables: Vec<_> = match new.variables {
        Some(all) => all.into_iter().map(|variable| (variable.name, variable.part)).collect(),
        None => {
            let (target, found) = databases::connection(state.cx.db.read(), &id).await?;
            caller.require("databases.read", &target)?;
            if found.is_file {
                let message = "This database is a file. Give the app its folder instead.";
                return Err(Error::conflict(message).into());
            }
            found.variables.into_iter().take(1).map(|usual| (usual.name, usual.part)).collect()
        }
    };
    let action = ConnectDatabase::new(new.service_id, id, variables)
        .build_time(new.build_time.unwrap_or_default());
    caller.change(&state, plan, action).await
}

/// Take a database away from an app
///
/// Deletes all env vars that the app has from it. The app keeps the connection until its next deploy.
#[utoipa::path(delete, path = "/databases/{id}/apps/{item}", operation_id = "disconnect_database",
    params(("id" = String, Path), ("item" = String, Path, description = "The app's ID")),
    responses((status = 200, body = Changed<Id>)))]
async fn disconnect_database(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DisconnectDatabase::new(item, id)).await
}

/// What to run, for a new service of the kind `database`
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseChoice {
    /// Such as `postgres`
    pub engine: String,
    /// The newest one that is supported by default. Later you can only change it to a newer one
    pub version: Option<String>,
    /// `app` by default
    pub username: Option<String>,
    /// `app` by default
    pub database_name: Option<String>,
    /// Empty makes a random one, which is in the answer
    #[schema(value_type = Option<String>)]
    pub password: Option<Secret>,
}

#[derive(Serialize, ToSchema)]
pub struct MadeService {
    pub id: String,
    /// The random password of a database, shown only this once
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// The address for apps with this password in it, shown only this once. If you chose the
    /// password yourself, it is only here for kinds that need a token instead of it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_url: Option<String>,
}

/// Adds the password to the answer, but only if the change was really made.
async fn with_password(
    state: &AppState,
    answer: ChangeAnswer<Ref>,
    password: Secret,
    random: bool,
) -> Result<ChangeAnswer<MadeService>, ApiError> {
    let mut answer = made(answer);
    if let ChangeAnswer::Done(Changed { value, .. }) = &mut answer {
        let db = state.cx.db.read();
        let url = databases::url_to_show(db, &value.id, &password, random).await?;
        value.connection_url = url.map(|url| url.expose().to_owned());
        value.password = random.then(|| password.expose().to_owned());
    }
    Ok(answer)
}

pub fn made(answer: ChangeAnswer<Ref>) -> ChangeAnswer<MadeService> {
    match answer {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => ChangeAnswer::Done(Changed {
            value: MadeService { id: value.id, password: None, connection_url: None },
            audit_event_id,
        }),
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    }
}

/// `POST /services` for a database.
pub async fn create(
    state: &AppState,
    caller: &Caller,
    plan: PlanOnly,
    new: NewService,
) -> Result<ChangeAnswer<MadeService>, ApiError> {
    if new.source.is_some() {
        return Err(Error::invalid("source", "A database has no source.").into());
    }
    let missing = || Error::invalid("database", "Choose what kind of database it is.");
    let database = new.database.ok_or_else(missing)?;
    let random = database.password.is_none();
    let action = CreateDatabase::new(NewDatabase {
        environment_id: new.environment_id,
        server_id: new.server_id.unwrap_or_else(|| LOCAL_SERVER.to_owned()),
        name: new.name,
        engine: database.engine,
        version: database.version,
        username: database.username,
        database_name: database.database_name,
        password: database.password,
        limits: Limits::default().with(&new.settings.unwrap_or_default())?,
    })?;
    let password = action.password().clone();
    with_password(state, caller.change(state, plan, action).await?, password, random).await
}

/// The service, if it is a database that the caller may see. Anyone else gets the same answer as
/// for one that does not exist.
pub async fn find(state: &AppState, caller: &Caller, id: &str) -> Result<Option<Found>, ApiError> {
    let found = Found::find_active(state.cx.db.read(), id).await?;
    if found.service.kind != ServiceKind::Database {
        return Ok(None);
    }
    caller.require("services.read", &found.target())?;
    Ok(Some(found))
}

/// `PATCH /services/{id}` for a database.
pub async fn change(
    state: &AppState,
    caller: &Caller,
    plan: PlanOnly,
    found: &Found,
    edit: EditService,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if edit.source.is_some() {
        return Err(Error::invalid("source", "A database has no source.").into());
    }
    let settings = edit.settings.unwrap_or_default();
    let action = ChangeDatabase::new(&found.service, edit.name, &settings)?;
    caller.change(state, plan, action).await
}
