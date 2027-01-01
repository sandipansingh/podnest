//! Whether the command before going live is tried on a copy of the database first, and how that went.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    deploys::RUNNING,
    rehearsal::{RehearsalState, RehearsalSwitch, SetRehearsal, is_on, last},
    services::Found,
};
use podnest_core::created_at_ms;
use podnest_db::{entities::deploys, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DatabaseRehearsal {
    /// Off by default
    pub on: bool,
    /// The newest one
    pub last: Option<RehearsalResult>,
}

/// How the command did on a copy of the database
#[derive(Debug, Serialize, ToSchema)]
pub struct RehearsalResult {
    pub deploy_id: String,
    pub deploy_number: i64,
    /// The name of the database
    pub database: String,
    /// When the backup was made that the copy comes from
    pub backup_at: Option<i64>,
    /// `waiting`, `passed`, `failed`, or `impossible` if it could not be tried. The deploy says why
    pub state: String,
    /// How long the command ran on the copy
    pub took_ms: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditDatabaseRehearsal {
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DatabaseRehearsalState {
    pub on: bool,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetRehearsal>(routes!(change))
}

/// Whether the command before going live is tried on a copy of the database first
#[utoipa::path(get, path = "/services/{id}/database-rehearsal",
    operation_id = "read_database_rehearsal", params(("id" = String, Path)),
    responses((status = 200, body = DatabaseRehearsal)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DatabaseRehearsal> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let mut shown = None;
    if let Some(last) = last(db, &id).await? {
        let deploy = deploys::Entity::find_by_id(&last.deploy_id).one(db).await?;
        let runs = deploy.is_some_and(|deploy| RUNNING.contains(&deploy.state));
        // engine may have ended before it could say that the deploy was stopped.
        if last.state != RehearsalState::Waiting || runs {
            shown = Some(RehearsalResult {
                backup_at: created_at_ms(&last.backup_id),
                deploy_id: last.deploy_id,
                deploy_number: last.deploy_number,
                database: last.database,
                state: match last.state {
                    RehearsalState::Waiting => "waiting",
                    RehearsalState::Passed => "passed",
                    RehearsalState::Failed => "failed",
                    RehearsalState::Impossible => "impossible",
                }
                .to_owned(),
                took_ms: last.took_ms,
            });
        }
    }
    Ok(Json(DatabaseRehearsal { on: is_on(db, &id).await?, last: shown }))
}

/// Try the command before going live on a copy of the database first, or not any more
///
/// The copy comes from the newest good backup of a PostgreSQL, MySQL or MariaDB database in the same
/// environment. On it, the command reaches nothing else. If it fails or cannot be tried, the deploy
/// stops and the real database stays as it is.
#[utoipa::path(put, path = "/services/{id}/database-rehearsal",
    operation_id = "set_database_rehearsal", params(("id" = String, Path)),
    request_body = EditDatabaseRehearsal,
    responses((status = 200, body = Changed<DatabaseRehearsalState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditDatabaseRehearsal>,
) -> Result<ChangeAnswer<RehearsalSwitch>, ApiError> {
    caller.change(&state, plan, SetRehearsal { service_id: id, on: edit.on }).await
}
