//! Projects, their environments, and tags.

mod copies;

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::{
    Ref, Target,
    areas::copies::{ChangeEnvironment, DuplicateEnvironment, DuplicateProject, DuplicateService},
    areas::environments::{CreateEnvironment, DeleteEnvironment, Place, RenameEnvironment},
    areas::projects::{CreateProject, DeleteProject, RenameProject},
};
use podnest_core::{Error, created_at_ms};
use podnest_db::{
    entities::{environments, projects},
    kinds::EnvironmentKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::{self, Id},
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateProject>(routes!(create))
        .change::<RenameProject>(routes!(rename))
        .change::<DeleteProject>(routes!(delete))
        .change::<DuplicateProject>(routes!(copies::project))
        .change::<DuplicateEnvironment>(routes!(copies::environment))
        .change::<DuplicateService>(routes!(copies::service))
        .change::<ChangeEnvironment>(routes!(copies::change_environment))
        .planned([
            later::read::<Value>("/projects/{id}/export", "Export for Podnest or Docker Compose"),
            later::change::<ImportProject, Id>(
                Method::POST,
                "/projects/import",
                "Import an export",
            ),
        ])
        .read(routes!(list_environments))
        .read(routes!(read_environment))
        .change::<CreateEnvironment>(routes!(create_environment))
        .change::<RenameEnvironment>(routes!(rename_environment))
        .change::<DeleteEnvironment>(routes!(delete_environment))
        .planned(later::crud::<Tag, NewTag, EditTag>("/tags", "tags"))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Project {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub slug: String,
    pub icon: Option<String>,
    pub created_at: i64,
}

impl From<projects::Model> for Project {
    fn from(row: projects::Model) -> Self {
        Self {
            created_at: created_at_ms(&row.id).unwrap_or_default(),
            id: row.id,
            team_id: row.team_id,
            name: row.name,
            slug: row.slug,
            icon: row.icon,
        }
    }
}

fn target(project: &projects::Model) -> Target {
    Target {
        team_id: project.team_id.clone(),
        project_id: Some(project.id.clone()),
        environment_id: None,
        kind: "project",
        id: Some(project.id.clone()),
    }
}

/// Projects you can see
#[utoipa::path(get, path = "/projects", operation_id = "list_projects", params(PageQuery),
    responses((status = 200, body = Page<Project>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Project>> {
    let rows = projects::Entity::find()
        .filter(projects::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(projects::Column::DeletedAt.is_null());
    let show = |project: projects::Model| {
        caller.access.allows("projects.read", &target(&project)).then(|| project.into())
    };
    let db = state.cx.db.read();
    let id_of = |project: &projects::Model| project.id.clone();
    let page = page.read(db, rows, projects::Column::Id, Order::OldestFirst, id_of, show).await?;
    Ok(Json(page))
}

/// One project
#[utoipa::path(get, path = "/projects/{id}", operation_id = "read_project",
    params(("id" = String, Path)), responses((status = 200, body = Project)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Project> {
    let project = projects::Entity::find_by_id(id)
        .filter(projects::Column::DeletedAt.is_null())
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("project"))?;
    caller.require("projects.read", &target(&project))?;
    Ok(Json(project.into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewProject {
    pub team_id: String,
    pub name: String,
}

/// Create a project
#[utoipa::path(post, path = "/projects", operation_id = "create_project",
    request_body = NewProject, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewProject>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateProject::new(new.team_id, new.name)).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditProject {
    pub name: String,
}

/// Rename a project
#[utoipa::path(patch, path = "/projects/{id}", operation_id = "change_project",
    params(("id" = String, Path)), request_body = EditProject,
    responses((status = 200, body = Changed<Id>)))]
async fn rename(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditProject>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RenameProject { id, name: edit.name }).await
}

/// Move a project to the bin
#[utoipa::path(delete, path = "/projects/{id}", operation_id = "delete_project",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteProject { id }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ImportProject {
    pub team_id: String,
    pub name: Option<String>,
    /// What `GET /projects/{id}/export` gave.
    pub export: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Environment {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub kind: EnvironmentKind,
}

impl From<&environments::Model> for Environment {
    fn from(row: &environments::Model) -> Self {
        Self {
            id: row.id.clone(),
            project_id: row.project_id.clone(),
            name: row.name.clone(),
            kind: row.kind,
        }
    }
}

/// Only what is in one project.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct InProject {
    project_id: Option<String>,
}

/// Environments you can see
#[utoipa::path(get, path = "/environments", operation_id = "list_environments",
    params(PageQuery, InProject), responses((status = 200, body = Page<Environment>)))]
async fn list_environments(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(within): Query<InProject>,
) -> Answer<Page<Environment>> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let ids = places.with(&caller.access, "environments.read", "environment");
    let mut rows = environments::Entity::find().filter(environments::Column::Id.is_in(ids));
    if let Some(project_id) = within.project_id {
        rows = rows.filter(environments::Column::ProjectId.eq(project_id));
    }
    let id_of = |row: &environments::Model| row.id.clone();
    let show = |row: environments::Model| Some((&row).into());
    Ok(Json(page.read(db, rows, environments::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// One environment
#[utoipa::path(get, path = "/environments/{id}", operation_id = "read_environment",
    params(("id" = String, Path)), responses((status = 200, body = Environment)))]
async fn read_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Environment> {
    let place = Place::find_active(state.cx.db.read(), &id).await?;
    caller.require("environments.read", &place.target("environment", &id))?;
    Ok(Json((&place.environment).into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewEnvironment {
    pub project_id: String,
    pub name: String,
}

/// Create an environment
#[utoipa::path(post, path = "/environments", operation_id = "create_environment",
    request_body = NewEnvironment, responses((status = 200, body = Changed<Id>)))]
async fn create_environment(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewEnvironment>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateEnvironment::new(new.project_id, new.name)).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditEnvironment {
    pub name: String,
}

/// Rename an environment
#[utoipa::path(patch, path = "/environments/{id}", operation_id = "change_environment",
    params(("id" = String, Path)), request_body = EditEnvironment,
    responses((status = 200, body = Changed<Id>)))]
async fn rename_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditEnvironment>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RenameEnvironment { id, name: edit.name }).await
}

/// Move an environment to the bin
#[utoipa::path(delete, path = "/environments/{id}", operation_id = "delete_environment",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteEnvironment { id }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Tag {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewTag {
    pub team_id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditTag {
    pub name: Option<String>,
    pub color: Option<String>,
}
