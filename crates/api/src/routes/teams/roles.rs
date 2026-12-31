//! The built-in roles and a team's own.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::teams::roles::{ChangeRole, CreateRole, DeleteRole},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::roles,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::{OfTeam, teams_with};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_roles))
        .read(routes!(read_role))
        .change::<CreateRole>(routes!(create_role))
        .change::<ChangeRole>(routes!(change_role))
        .change::<DeleteRole>(routes!(delete_role))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Role {
    pub id: String,
    /// Empty for the built-in roles.
    pub team_id: Option<String>,
    pub name: String,
    /// Such as `projects.read`, `projects.*` or `*.read`.
    pub permissions: Vec<String>,
    pub built_in: bool,
}

impl From<roles::Model> for Role {
    fn from(row: roles::Model) -> Self {
        Self {
            permissions: serde_json::from_value(row.permissions.0).unwrap_or_default(),
            id: row.id,
            team_id: row.team_id,
            name: row.name,
            built_in: row.built_in,
        }
    }
}

/// Everyone may see the built-in roles.
fn visible(caller: &Caller) -> Condition {
    Condition::any()
        .add(roles::Column::TeamId.is_null())
        .add(roles::Column::TeamId.is_in(teams_with(caller, "roles.read")))
}

/// The built-in roles and those of your teams
#[utoipa::path(get, path = "/roles", operation_id = "list_roles", params(PageQuery, OfTeam),
    responses((status = 200, body = Page<Role>)))]
async fn list_roles(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(OfTeam { team_id }): Query<OfTeam>,
) -> Answer<Page<Role>> {
    let mut rows = roles::Entity::find().filter(visible(&caller));
    if let Some(team_id) = team_id {
        // The built-in ones can be used in every team.
        let of_team = Condition::any()
            .add(roles::Column::TeamId.is_null())
            .add(roles::Column::TeamId.eq(team_id));
        rows = rows.filter(of_team);
    }
    let id_of = |role: &roles::Model| role.id.clone();
    let show = |role: roles::Model| Some(role.into());
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, roles::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// One role
#[utoipa::path(get, path = "/roles/{id}", operation_id = "read_role",
    params(("id" = String, Path)), responses((status = 200, body = Role)))]
async fn read_role(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Role> {
    let role = roles::Entity::find_by_id(id).filter(visible(&caller));
    let role = role.one(state.cx.db.read()).await?.ok_or_else(|| Error::not_found("role"))?;
    Ok(Json(role.into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewRole {
    pub team_id: String,
    pub name: String,
    /// You can only give what you have yourself.
    pub permissions: Vec<String>,
}

/// Create a role
#[utoipa::path(post, path = "/roles", operation_id = "create_role",
    request_body = NewRole, responses((status = 200, body = Changed<Id>)))]
async fn create_role(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewRole>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateRole::new(new.team_id, new.name, new.permissions)).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditRole {
    pub name: Option<String>,
    /// Replaces the whole list.
    pub permissions: Option<Vec<String>>,
}

/// Change a role for everyone who has it
#[utoipa::path(patch, path = "/roles/{id}", operation_id = "change_role",
    params(("id" = String, Path)), request_body = EditRole,
    responses((status = 200, body = Changed<Id>)))]
async fn change_role(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(EditRole { name, permissions }): Body<EditRole>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeRole { id, name, permissions }).await
}

/// Delete a role that nobody has
#[utoipa::path(delete, path = "/roles/{id}", operation_id = "delete_role",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_role(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteRole { id }).await
}
