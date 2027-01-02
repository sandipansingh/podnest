//! Podnest itself: is it well, which version is it, and updates.

mod doctor;
mod domains;
pub(crate) mod features;
mod fix;

use std::path::Path;

use axum::{Json, extract::State};
use podnest_actions::{
    Ref,
    areas::{
        doctor::FixProblem,
        system::{self, ChangeOwnDomains, UpdatePodnest},
    },
};
use podnest_core::is_newer;
use podnest_db::{
    entities::settings,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, EngineClient, PlanOnly, Query,
    Routes, engine_client::EngineHealth, later::Id,
};

pub use doctor::Finding;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(health))
        .read(routes!(version))
        .read(routes!(features::read))
        .change::<UpdatePodnest>(routes!(update))
        .read(routes!(domains::read))
        .read(routes!(domains::check))
        .change::<ChangeOwnDomains>(routes!(domains::change))
        .read(routes!(doctor))
        .change::<FixProblem>(routes!(fix::fix))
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
    /// A newer version than the one that runs. Only known with the setting `updates.look`.
    pub newest: Option<String>,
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
    /// Somebody went back to an older version, which only stops at `failed`. Nothing failed.
    #[serde(default, skip_serializing)]
    #[schema(ignore)]
    went_back: bool,
}

impl UpdateStatus {
    /// Of the last update. One that failed is over once its version or a newer one runs, because an
    /// older Podnest does not clear the file after an update in a terminal.
    fn of_update(folder: &Path) -> Option<Self> {
        let running = env!("CARGO_PKG_VERSION");
        let is_over = |tried: &str| tried == running || is_newer(running, tried);
        Self::read(folder, "update", "update").filter(|update| {
            update.state != "failed" || !update.went_back && !is_over(&update.tried)
        })
    }

    /// From the two files that engine and the server exchange next to engine's socket, such as
    /// `update-request` and `update-status.json`. `what` is what starts, in plain words.
    fn read(folder: &Path, name: &str, what: &str) -> Option<Self> {
        let request = folder.join(format!("{name}-request")).metadata();
        if let Ok(request) = request {
            let at = request.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
            return Some(Self {
                state: "waiting".to_owned(),
                tried: String::new(),
                message: format!("The server starts the {what} in a moment."),
                at: at.as_millis() as i64,
                went_back: false,
            });
        }
        let text = std::fs::read(folder.join(format!("{name}-status.json"))).ok()?;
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
    let running = env!("CARGO_PKG_VERSION");
    Ok(Json(Version {
        version: running.to_owned(),
        engine: engine.health().await,
        update: state.config.engine_socket.parent().and_then(UpdateStatus::of_update),
        newest: newest(&state).await?.filter(|newest| is_newer(newest, running)),
    }))
}

/// What engine saved when it looked last.
async fn newest(state: &AppState) -> podnest_core::Result<Option<String>> {
    let rows = settings::Entity::find()
        .filter(settings::Column::Key.is_in(["updates.look", "updates.newest"]))
        .all(state.cx.db.read())
        .await?;
    let value = |key: &str| {
        let row = rows.iter().find(|row| row.key == key)?;
        row.value.as_ref().map(|value| &value.0)
    };
    // Switched off, what it knew gets old.
    let is_on = value("updates.look").is_some_and(|value| *value == true);
    let version = value("updates.newest").and_then(|value| value["version"].as_str());
    Ok(version.filter(|_| is_on).map(str::to_owned))
}

/// Update Podnest to the newest version. Hosted sites keep running
#[utoipa::path(post, path = "/system/update", operation_id = "update_podnest",
    responses((status = 200, body = Changed<Id>)))]
async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, UpdatePodnest::default()).await
}

/// Look for problems, with a fix for each
#[utoipa::path(get, path = "/system/doctor", operation_id = "read_doctor",
    responses((status = 200, body = Vec<Finding>)))]
async fn doctor(State(state): State<AppState>, caller: Caller) -> Answer<Vec<Finding>> {
    let target = system::target(state.cx.db.read()).await?;
    caller.require("system.read", &target)?;
    Ok(Json(doctor::look(&state, &target.team_id).await?))
}
