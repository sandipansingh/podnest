//! Podnest itself: is it well, which version is it, and updates.

mod doctor;

use std::path::Path;

use axum::{Json, extract::State, http::Method};
use podnest_actions::{
    Ref,
    areas::system::{self, UpdatePodnest},
};
use podnest_db::sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, EngineClient, PlanOnly, Query,
    Routes,
    engine_client::EngineHealth,
    later::{self, Id},
};

pub use doctor::Finding;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(health))
        .read(routes!(version))
        .change::<UpdatePodnest>(routes!(update))
        .read(routes!(doctor))
        .planned([later::act::<Id>(
            Method::POST,
            "/system/doctor/{name}/fix",
            "Let Podnest fix a problem by itself",
        )])
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Health {
    /// Always `ok`. If `web` or its database has a problem, the answer is an error.
    pub status: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Version {
    pub version: String,
    pub engine: EngineHealth,
    /// The last update. Empty if there was none.
    pub update: Option<UpdateStatus>,
}

/// How an update is going. `web` restarts in the middle of it, so keep asking.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct UpdateStatus {
    /// `waiting`, `running`, `done` or `failed`. After `failed`, the version from before runs.
    pub state: String,
    /// The version it wanted to install. Empty while that is not known.
    #[serde(default)]
    pub tried: String,
    /// For people.
    #[serde(default)]
    pub message: String,
    /// When this was last written.
    #[serde(default)]
    pub at: i64,
}

impl UpdateStatus {
    /// From the two files that engine and the server exchange next to engine's socket.
    fn read(folder: &Path) -> Option<Self> {
        let request = folder.join("update-request").metadata();
        if let Ok(request) = request {
            let at = request.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
            return Some(Self {
                state: "waiting".to_owned(),
                tried: String::new(),
                message: "The server starts the update in a moment.".to_owned(),
                at: at.as_millis() as i64,
            });
        }
        let text = std::fs::read(folder.join("update-status.json")).ok()?;
        let status: Self = serde_json::from_slice(&text).ok()?;
        // The server's scripts count in seconds.
        Some(Self { at: status.at * 1000, ..status })
    }
}

/// Whether `web` and its database work. Needs no sign-in, because the installer asks for it
#[utoipa::path(get, path = "/system/health", operation_id = "read_health",
    responses((status = 200, body = Health)))]
async fn health(State(state): State<AppState>) -> Answer<Health> {
    state.cx.db.read().execute_unprepared("SELECT 1").await?;
    Ok(Json(Health { status: "ok".to_owned() }))
}

/// The version that runs, and how `engine` is doing
#[utoipa::path(get, path = "/system/version", operation_id = "read_version",
    responses((status = 200, body = Version)))]
async fn version(State(state): State<AppState>, _: Caller) -> Answer<Version> {
    let engine: &EngineClient = &state.engine;
    Ok(Json(Version {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        engine: engine.health().await,
        update: state.config.engine_socket.parent().and_then(UpdateStatus::read),
    }))
}

/// Update Podnest to the newest version. Hosted sites keep running
#[utoipa::path(post, path = "/system/update", operation_id = "update_podnest",
    responses((status = 200, body = Changed<Id>)))]
async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, UpdatePodnest {}).await
}

/// Look for problems, with a fix for each
#[utoipa::path(get, path = "/system/doctor", operation_id = "read_doctor",
    responses((status = 200, body = Vec<Finding>)))]
async fn doctor(State(state): State<AppState>, caller: Caller) -> Answer<Vec<Finding>> {
    let target = system::target(state.cx.db.read()).await?;
    caller.require("system.read", &target)?;
    Ok(Json(doctor::look(&state, &target.team_id).await?))
}
