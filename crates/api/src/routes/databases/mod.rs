//! What only databases have. Creating one is `POST /services` with the kind `database`.

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::areas::databases::{self, SetPassword};
use podnest_core::Secret;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::{self, Id},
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

#[derive(Serialize, ToSchema)]
pub struct MadePassword {
    pub id: String,
    /// The random password, shown only this once. Empty if you chose it yourself
    pub password: Option<String>,
}

/// Change the password
#[utoipa::path(post, path = "/databases/{id}/password", operation_id = "set_database_password",
    params(("id" = String, Path)), request_body = NewPassword,
    responses((status = 200, body = Changed<MadePassword>)))]
async fn set_password(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPassword>,
) -> Result<ChangeAnswer<MadePassword>, ApiError> {
    let random = new.password.is_none();
    let action = SetPassword::new(id, new.password)?;
    let password = random.then(|| action.password().expose().to_owned());
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => ChangeAnswer::Done(Changed {
            value: MadePassword { id: value.id, password },
            audit_event_id,
        }),
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicAccess {
    pub enabled: bool,
    pub port: Option<i64>,
    pub tls: Option<bool>,
}
