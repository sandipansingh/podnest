//! Known holes in the apps that run, and the nightly check that finds them.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        environments::Place,
        hole_watch::{self, CheckHoles, FoundHoles, SetHoleWatch, Watch},
        server_safety::{self, Hole, PERMISSION},
        services::Found,
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::{environments, projects, servers, services},
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(of_service))
        .change::<SetHoleWatch>(routes!(switch_on))
        .change::<SetHoleWatch>(routes!(switch_off))
        .change::<CheckHoles>(routes!(check))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HoleWatch {
    /// Whether any server is checked every night.
    pub on: bool,
    /// All servers, for those who may switch the check on. Empty for others.
    pub servers: Vec<WatchedServer>,
    /// The apps and databases that were checked and that you may see, the worst first.
    pub apps: Vec<CheckedApp>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WatchedServer {
    pub id: String,
    pub name: String,
    /// Empty while the check is off.
    pub watch: Option<Watch>,
    /// A check or a scan was ordered and has not ended.
    pub working: bool,
    /// When the last check ended, in milliseconds.
    pub checked_at: Option<i64>,
    /// Why the last check left out some or all apps.
    pub problem: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CheckedApp {
    pub service_id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub project_id: String,
    pub project: String,
    pub environment: String,
    /// When it was checked, in milliseconds.
    pub at: i64,
    /// Whether the scanner found any programs it knows. If not, no holes says nothing.
    pub known: bool,
    pub critical: u32,
    pub high: u32,
    pub medium: u32,
    /// Low ones, and those that nobody has judged yet.
    pub other: u32,
    /// How many of all are closed in a newer version.
    pub fixable: u32,
    /// Why it could not be checked.
    pub problem: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HolesOfApp {
    #[serde(flatten)]
    pub app: CheckedApp,
    /// The worst ones, first those that a newer version closes.
    pub worst: Vec<Hole>,
}

fn checked(service: services::Model, place: &Place, found: &FoundHoles) -> CheckedApp {
    let app = &found.app;
    CheckedApp {
        service_id: service.id,
        name: service.name,
        kind: service.kind,
        project_id: place.project.id.clone(),
        project: place.project.name.clone(),
        environment: place.environment.name.clone(),
        at: found.at,
        known: app.known,
        critical: app.critical,
        high: app.high,
        medium: app.medium,
        other: app.other,
        fixable: app.fixable,
        problem: app.problem.clone(),
    }
}

/// Known holes in all apps you may see, and which servers are checked for them every night
#[utoipa::path(get, path = "/hole-watch", operation_id = "read_hole_watch",
    responses((status = 200, body = HoleWatch)))]
async fn list(State(state): State<AppState>, caller: Caller) -> Answer<HoleWatch> {
    let db = state.cx.db.read();
    let mut watched = hole_watch::watched(db).await?;
    let on = !watched.is_empty();

    // A server that is not checked any more would show old news.
    let mut found = hole_watch::all_found(db).await?;
    found.retain(|_, found| watched.contains_key(&found.server_id));
    let mut apps = Vec::new();
    if !found.is_empty() {
        let rows = projects::Entity::find()
            .filter(projects::Column::TeamId.is_in(caller.access.team_ids()))
            .filter(projects::Column::DeletedAt.is_null());
        let projects: BTreeMap<_, _> =
            rows.all(db).await?.into_iter().map(|row| (row.id.clone(), row)).collect();
        let rows = environments::Entity::find()
            .filter(environments::Column::ProjectId.is_in(projects.keys()))
            .filter(environments::Column::DeletedAt.is_null());
        let environments: BTreeMap<_, _> =
            rows.all(db).await?.into_iter().map(|row| (row.id.clone(), row)).collect();
        let rows = services::Entity::find()
            .filter(services::Column::EnvironmentId.is_in(environments.keys()))
            .filter(services::Column::DeletedAt.is_null());
        for service in rows.all(db).await? {
            let Some(found) = found.get(&service.id) else { continue };
            // Moved away since.
            if service.server_id != found.server_id {
                continue;
            }
            let environment = environments[&service.environment_id].clone();
            let project = projects[&environment.project_id].clone();
            let place = Place { environment, project };
            if caller.access.allows("services.read", &place.target("service", &service.id)) {
                apps.push(checked(service, &place, found));
            }
        }
    }
    apps.sort_by(|a, b| {
        let bad = |app: &CheckedApp| (app.critical, app.high, app.medium, app.other);
        bad(b).cmp(&bad(a)).then_with(|| (&a.name, &a.service_id).cmp(&(&b.name, &b.service_id)))
    });

    let mut shown = Vec::new();
    for server in servers::Entity::find().order_by_asc(servers::Column::Id).all(db).await? {
        if !caller.access.allows(PERMISSION, &server_safety::target(db, &server.id).await?) {
            continue;
        }
        let last = hole_watch::last(db, &server.id).await?.unwrap_or_default();
        shown.push(WatchedServer {
            watch: watched.remove(&server.id),
            working: hole_watch::is_busy(db, &server.id).await?,
            checked_at: last.ended_at,
            problem: last.problem,
            id: server.id,
            name: server.name,
        });
    }
    Ok(Json(HoleWatch { on, servers: shown, apps }))
}

/// Known holes in one app or database
#[utoipa::path(get, path = "/services/{id}/holes", operation_id = "read_service_holes",
    params(("id" = String, Path)), responses((status = 200, body = HolesOfApp)))]
async fn of_service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<HolesOfApp> {
    let db = state.cx.db.read();
    let service = Found::find_active(db, &id).await?;
    caller.require("services.read", &service.target())?;
    let watched: BTreeSet<_> = hole_watch::watched(db).await?.into_keys().collect();
    let found = hole_watch::found(db, &id).await?.filter(|found| {
        found.server_id == service.service.server_id && watched.contains(&found.server_id)
    });
    let found = found.ok_or_else(|| Error::not_found("check"))?;
    let app = checked(service.service, &service.place, &found);
    Ok(Json(HolesOfApp { app, worst: found.app.worst }))
}

/// Check the apps of a server for known holes every night, and tell their teams about new ones
#[utoipa::path(put, path = "/servers/{id}/hole-watch", operation_id = "watch_server_for_holes",
    params(("id" = String, Path)), request_body = Watch,
    responses((status = 200, body = Changed<Id>)))]
async fn switch_on(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(watch): Body<Watch>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetHoleWatch { server_id, watch: Some(watch) }).await
}

/// Stop checking the apps of a server for known holes
#[utoipa::path(delete, path = "/servers/{id}/hole-watch",
    operation_id = "stop_watching_server_for_holes",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn switch_off(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetHoleWatch { server_id, watch: None }).await
}

/// Check the apps of a watched server for known holes now
#[utoipa::path(post, path = "/servers/{id}/hole-watch/check", operation_id = "check_server_for_holes",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn check(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CheckHoles { server_id }).await
}
