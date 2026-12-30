//! What only databases have. Creating one is `POST /services` with the kind `database`.

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::{
    LOCAL_SERVER, Ref,
    areas::{
        databases::{self, ChangeDatabase, CreateDatabase, Limits, NewDatabase, SetPassword},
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
    later::{self, Id},
    routes::services::{EditService, NewService},
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(connection)).change::<SetPassword>(routes!(set_password)).planned([
        later::change::<PublicAccess, Id>(
            Method::POST,
            "/databases/{id}/public-access",
            "Open it to the internet, or close it",
        ),
    ])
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
    let public_host = found.public_port.and_then(|_| state.config.dashboard_domain.clone());
    Ok(Json(Connection {
        engine: found.engine,
        version: found.version,
        username: found.username,
        database_name: found.database_name,
        host: found.host,
        port: found.port.into(),
        public_host,
        public_port: found.public_port,
        url_without_password: found.url_without_password,
    }))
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
    pub port: Option<i64>,
    pub tls: Option<bool>,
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
