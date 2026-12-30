//! Podnest itself: is it well, which version is it, and updates.

use axum::{Json, extract::State, http::Method};
use podnest_db::sea_orm::ConnectionTrait;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, AppState, Caller, EngineClient, Routes,
    engine_client::EngineHealth,
    later::{self, Id},
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(health)).read(routes!(version)).planned([
        later::act::<Id>(Method::POST, "/system/update", "Update Podnest"),
        later::read::<Vec<Finding>>("/system/doctor", "Look for problems, with a fix for each"),
    ])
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
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Finding {
    pub name: String,
    pub ok: bool,
    pub message: String,
    pub fix: Option<String>,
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
    }))
}
