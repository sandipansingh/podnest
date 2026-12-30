//! What only databases have. Creating one is `POST /services` with the kind `database`.

mod tunnel;

use axum::{
    Json,
    extract::{Path, State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection},
    http::{HeaderMap, header},
    response::Response,
};
use podnest_actions::{
    ActorKind, LOCAL_SERVER, Ref,
    areas::{
        databases::{
            self, ChangeDatabase, CreateDatabase, Limits, NewDatabase, OpenTunnel, SetPassword,
            SetPublicAccess,
        },
        services::Found,
    },
};
use podnest_core::{Error, Secret};
use podnest_db::kinds::ServiceKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    answer,
    later::Id,
    routes::services::{EditService, NewService},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(connection))
        .read(routes!(open_tunnel))
        .change::<SetPassword>(routes!(set_password))
        .change::<SetPublicAccess>(routes!(set_public_access))
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Connection {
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
    /// With this file, a program can check that it talks to this database, such as with
    /// `sslmode=verify-ca` and `sslrootcert` for PostgreSQL. Empty if it is closed, or open without
    /// TLS
    pub certificate: Option<String>,
    /// Holds the word PASSWORD in place of the password
    pub url_without_password: String,
}

/// How to connect
#[utoipa::path(get, path = "/databases/{id}/connection", operation_id = "read_connection",
    params(("id" = String, Path)), responses((status = 200, body = Connection)))]
async fn connection(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Connection> {
    let (target, found) = databases::connection(state.cx.db.read(), &id).await?;
    caller.require("databases.read", &target)?;
    let public_host = found
        .public_port
        .and_then(|_| found.server_host.or_else(|| state.config.dashboard_domain.clone()));
    Ok(Json(Connection {
        engine: found.engine,
        version: found.version,
        username: found.username,
        database_name: found.database_name,
        host: found.host,
        port: found.port.into(),
        public_host,
        public_port: found.public_port,
        certificate: found.certificate,
        url_without_password: found.url_without_password,
    }))
}

/// Connect to it from your own computer, as a WebSocket
///
/// One WebSocket is one connection to the database, and carries its bytes in binary messages. The
/// database still asks for its password. An AI cannot use this.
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
    let upgrade = upgrade.map_err(|_| Error::invalid("", "This address needs a WebSocket."))?;

    let environment_id = target.environment_id.unwrap_or_default();
    let path = format!(
        "/databases/{id}/tunnel?name={}&environment_id={environment_id}&port={}",
        found.host, found.port
    );
    let database = tunnel::connect(&state.config.engine_socket, &path).await?;
    let record = OpenTunnel { id };
    if !record.is_recorded(&state.cx, &caller.actor).await? {
        podnest_actions::run(&state.cx, &caller.actor, record).await?;
    }
    Ok(upgrade
        .max_message_size(tunnel::LARGEST_MESSAGE)
        .on_upgrade(move |socket| tunnel::carry(socket, database)))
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
    let password = random.then(|| action.password().clone());
    Ok(made(caller.change(&state, plan, action).await?, password))
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicAccess {
    pub enabled: bool,
    /// From 1024 to 65535. The one it has, or a free one, by default
    pub port: Option<i64>,
    /// On by default, if this kind of database can
    pub tls: Option<bool>,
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
    let PublicAccess { enabled, port, tls } = new;
    caller.change(&state, plan, SetPublicAccess { id, enabled, port, tls }).await
}

/// What to run, for a new service of the kind `database`
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DatabaseChoice {
    /// Such as `postgres`
    pub engine: String,
    /// The newest one that is supported by default. It cannot be changed later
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
}

/// Adds the password to the answer, but only if the change was really made.
pub fn made(answer: ChangeAnswer<Ref>, password: Option<Secret>) -> ChangeAnswer<MadeService> {
    match answer {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let password = password.map(|password| password.expose().to_owned());
            ChangeAnswer::Done(Changed {
                value: MadeService { id: value.id, password },
                audit_event_id,
            })
        }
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
    let password = random.then(|| action.password().clone());
    Ok(made(caller.change(state, plan, action).await?, password))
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
