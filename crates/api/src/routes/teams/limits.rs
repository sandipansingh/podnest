//! The most that a team, project, environment or service may use.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::teams::{
        given,
        limits::{Amounts, ChangeLimit, CreateLimit, DeleteLimit, NewAmounts},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{limits, projects},
    kinds::ScopeType,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, sea_query::ExprTrait},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::{for_install, teams_with};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_limits))
        .read(routes!(read_limit))
        .change::<CreateLimit>(routes!(create_limit))
        .change::<ChangeLimit>(routes!(change_limit))
        .change::<DeleteLimit>(routes!(delete_limit))
}

/// Empty means no limit.
#[derive(Debug, Serialize, ToSchema)]
pub struct Limit {
    pub id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    /// 1000 is one processor core.
    pub cpu_milli: Option<i64>,
    pub memory_mb: Option<i64>,
    /// Planned. It cannot be set yet.
    pub disk_mb: Option<i64>,
    pub services_max: Option<i64>,
}

impl From<limits::Model> for Limit {
    fn from(row: limits::Model) -> Self {
        Self {
            id: row.id,
            scope_type: row.scope_type,
            scope_id: row.scope_id,
            cpu_milli: row.cpu_milli,
            memory_mb: row.memory_mb,
            disk_mb: row.disk_mb,
            services_max: row.services_max,
        }
    }
}

/// The limits of everything in which the caller has `limits.read`. The owner of the install also
/// sees the limits of whole teams, because they set them.
async fn visible(state: &AppState, caller: &Caller) -> Result<Condition> {
    use limits::Column::{ScopeId, ScopeType as Scope};
    const READ: &str = "limits.read";

    let db = state.cx.db.read();
    let access = &caller.access;
    let mut teams = Condition::all().add(Scope.eq(ScopeType::Team));
    if !for_install(state, caller, "limits.create").await? {
        teams = teams.add(ScopeId.is_in(teams_with(caller, READ)));
    }
    let rows = projects::Entity::find()
        .filter(projects::Column::TeamId.is_in(access.team_ids()))
        .filter(projects::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let projects = rows.into_iter().filter_map(|project| {
        let target = Target {
            team_id: project.team_id,
            project_id: Some(project.id.clone()),
            environment_id: None,
            kind: "limit",
            id: None,
        };
        access.allows(READ, &target).then_some(project.id)
    });
    let environments = Places::load(db, access).await?.with(access, READ, "limit");
    let services = Places::services(environments.clone());
    Ok(Condition::any()
        .add(teams)
        .add(Scope.eq(ScopeType::Project).and(ScopeId.is_in(projects)))
        .add(Scope.eq(ScopeType::Environment).and(ScopeId.is_in(environments)))
        .add(Scope.eq(ScopeType::Service).and(ScopeId.in_subquery(services))))
}

/// Limits you can see
#[utoipa::path(get, path = "/limits", operation_id = "list_limits", params(PageQuery),
    responses((status = 200, body = Page<Limit>)))]
async fn list_limits(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Limit>> {
    let rows = limits::Entity::find().filter(visible(&state, &caller).await?);
    let id_of = |row: &limits::Model| row.id.clone();
    let show = |row: limits::Model| Some(row.into());
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, limits::Column::Id, Order::OldestFirst, id_of, show).await?))
}

/// One limit
#[utoipa::path(get, path = "/limits/{id}", operation_id = "read_limit",
    params(("id" = String, Path)), responses((status = 200, body = Limit)))]
async fn read_limit(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Limit> {
    let row = limits::Entity::find_by_id(id).filter(visible(&state, &caller).await?);
    let row = row.one(state.cx.db.read()).await?.ok_or_else(|| Error::not_found("limit"))?;
    Ok(Json(row.into()))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewLimit {
    /// Only the owner of the install sets the limit of a whole team.
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub cpu_milli: Option<i64>,
    pub memory_mb: Option<i64>,
    /// Planned. It cannot be set yet.
    pub disk_mb: Option<i64>,
    pub services_max: Option<i64>,
}

/// Set a limit
#[utoipa::path(post, path = "/limits", operation_id = "create_limit",
    request_body = NewLimit, responses((status = 200, body = Changed<Id>)))]
async fn create_limit(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewLimit>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let NewLimit { scope_type, scope_id, cpu_milli, memory_mb, disk_mb, services_max } = new;
    let amounts = Amounts { cpu_milli, memory_mb, disk_mb, services_max };
    caller.change(&state, plan, CreateLimit::new(scope_type, scope_id, amounts)).await
}

/// `null` takes one limit away. What is missing stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditLimit {
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub cpu_milli: Option<Option<i64>>,
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub memory_mb: Option<Option<i64>>,
    /// Planned. It cannot be set yet.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub disk_mb: Option<Option<i64>>,
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub services_max: Option<Option<i64>>,
}

/// Change a limit. What runs already goes on
#[utoipa::path(patch, path = "/limits/{id}", operation_id = "change_limit",
    params(("id" = String, Path)), request_body = EditLimit,
    responses((status = 200, body = Changed<Id>)))]
async fn change_limit(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditLimit>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let EditLimit { cpu_milli, memory_mb, disk_mb, services_max } = edit;
    let amounts = NewAmounts { cpu_milli, memory_mb, disk_mb, services_max };
    caller.change(&state, plan, ChangeLimit { id, amounts }).await
}

/// Remove a limit
#[utoipa::path(delete, path = "/limits/{id}", operation_id = "delete_limit",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_limit(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteLimit { id }).await
}
