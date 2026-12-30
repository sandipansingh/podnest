//! Projects, their environments, and tags.

use axum::{
    Json,
    extract::{Path, State},
    http::Method,
};
use podnest_actions::{
    Target,
    areas::projects::{CreateProject, DeleteProject, ProjectRef, RenameProject},
};
use podnest_core::{Error, created_at_ms};
use podnest_db::{
    entities::projects,
    kinds::EnvironmentKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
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
        .planned([
            later::change::<NewDuplicate, Id>(
                Method::POST,
                "/projects/{id}/duplicate",
                "Copy a project",
            ),
            later::read::<Value>("/projects/{id}/export", "Export for Podnest or Docker Compose"),
            later::change::<ImportProject, Id>(
                Method::POST,
                "/projects/import",
                "Import an export",
            ),
        ])
        .planned(later::crud::<Environment, NewEnvironment, EditEnvironment>(
            "/environments",
            "environments",
        ))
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
) -> Result<ChangeAnswer<ProjectRef>, ApiError> {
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
) -> Result<ChangeAnswer<ProjectRef>, ApiError> {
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
) -> Result<ChangeAnswer<ProjectRef>, ApiError> {
    caller.change(&state, plan, DeleteProject { id }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewDuplicate {
    pub name: String,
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
    /// Only people who may change it can deploy to it.
    pub locked: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewEnvironment {
    pub project_id: String,
    pub name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditEnvironment {
    pub name: Option<String>,
    pub locked: Option<bool>,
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
