//! Who may visit the apps of a whole environment or project.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Action, Ref,
    areas::{
        services::Found,
        site_rules::Login,
        visitor_access::{self, Access, Scope, SetVisitorAccess, Shared},
    },
};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{
    entities::environments,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .read(routes!(read_of_service))
        .change::<SetVisitorAccess>(routes!(set_of_project))
        .change::<SetVisitorAccess>(routes!(set_of_environment))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VisitorAccess {
    /// What the project chose. Empty leaves it to each app
    pub project: Option<SharedAccess>,
    /// Its environments. One without a choice follows the project, and a preview follows its app
    pub environments: Vec<EnvironmentAccess>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct EnvironmentAccess {
    pub environment_id: String,
    pub access: Option<SharedAccess>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SharedAccess {
    pub access: AccessKind,
    /// The name that goes with the password
    pub username: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccessKind {
    /// Everyone, unless an app says otherwise
    Open,
    /// People who know a name and a password. An app with a password of its own keeps that
    Password,
    /// Only people who may see the app in Podnest, after they sign in
    SignIn,
}

impl From<Shared> for SharedAccess {
    fn from(shared: Shared) -> Self {
        let (access, username) = match shared {
            Shared::Open => (AccessKind::Open, None),
            Shared::SignIn => (AccessKind::SignIn, None),
            Shared::Password { login } => (AccessKind::Password, Some(login.username)),
        };
        Self { access, username }
    }
}

/// What a service gets from its environment or project.
#[derive(Debug, Serialize, ToSchema)]
pub struct AccessOfService {
    /// Empty if nobody closed the environment or project
    pub shared: Option<SharedAccess>,
    /// The environment that chose it. Empty if it was the project
    pub environment_id: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewVisitorAccess {
    /// Empty takes the choice away
    pub access: Option<AccessKind>,
    /// Only with `password`, like the next one
    pub username: Option<String>,
    /// At least 8 characters
    #[schema(value_type = Option<String>)]
    pub password: Option<Secret>,
}

/// Who may visit the apps of a project and of its environments
#[utoipa::path(get, path = "/projects/{id}/visitor-access", operation_id = "read_visitor_access",
    params(("id" = String, Path)), responses((status = 200, body = VisitorAccess)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<VisitorAccess> {
    let db = state.cx.db.read();
    let target = Scope::Project(id.clone()).target(db).await?;
    caller.require("projects.read", &target)?;
    let rows = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&*id))
        .filter(environments::Column::DeletedAt.is_null())
        .order_by_asc(environments::Column::Id);
    let mut environments = Vec::new();
    for row in rows.all(db).await? {
        let access = visitor_access::chosen(db, &row.id).await?.map(Into::into);
        environments.push(EnvironmentAccess { environment_id: row.id, access });
    }
    let project = visitor_access::chosen(db, &id).await?.map(Into::into);
    Ok(Json(VisitorAccess { project, environments }))
}

/// Who may visit a service because of its environment or project
#[utoipa::path(get, path = "/services/{id}/visitor-access",
    operation_id = "read_visitor_access_of_service",
    params(("id" = String, Path)), responses((status = 200, body = AccessOfService)))]
async fn read_of_service(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<AccessOfService> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let (environment_id, shared) = match visitor_access::of_service(db, &id).await? {
        None => (None, None),
        Some((Scope::Project(_), shared)) => (None, Some(shared.into())),
        Some((Scope::Environment(id), shared)) => (Some(id), Some(shared.into())),
    };
    Ok(Json(AccessOfService { shared, environment_id }))
}

/// Choose who may visit all apps of a project
///
/// An environment with a choice of its own keeps it. New apps follow from their first moment.
#[utoipa::path(put, path = "/projects/{id}/visitor-access",
    operation_id = "set_visitor_access_of_project",
    params(("id" = String, Path)), request_body = NewVisitorAccess,
    responses((status = 200, body = Changed<Id>)))]
async fn set_of_project(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewVisitorAccess>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    set(&state, caller, plan, Scope::Project(id), new).await
}

/// Choose who may visit all apps of an environment
///
/// This wins over the choice of its project, also if it is `open`.
#[utoipa::path(put, path = "/environments/{id}/visitor-access",
    operation_id = "set_visitor_access_of_environment",
    params(("id" = String, Path)), request_body = NewVisitorAccess,
    responses((status = 200, body = Changed<Id>)))]
async fn set_of_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewVisitorAccess>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    set(&state, caller, plan, Scope::Environment(id), new).await
}

async fn set(
    state: &AppState,
    caller: Caller,
    plan: PlanOnly,
    scope: Scope,
    new: NewVisitorAccess,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let access = match (new.access, new.username, new.password) {
        (Some(AccessKind::Password), Some(username), Some(password)) => {
            // Not for everybody, because the work below is heavy.
            let target = scope.target(state.cx.db.read()).await?;
            caller.require(SetVisitorAccess::PERMISSION, &target)?;
            // The hash takes long on purpose, and must not hold up other requests.
            let hash = move || Login::new(username, &password);
            let login = tokio::task::spawn_blocking(hash).await.internal()??;
            Some(Access::Password { login })
        }
        (Some(AccessKind::Password), None, _) => {
            return Err(Error::invalid("username", "Write a name for the password.").into());
        }
        (Some(AccessKind::Password), ..) => {
            return Err(Error::invalid("password", "Write a password.").into());
        }
        (_, Some(_), _) | (_, _, Some(_)) => {
            let why = "A name and a password only go with the access \"password\".";
            return Err(Error::invalid("access", why).into());
        }
        (Some(AccessKind::Open), ..) => Some(Access::Open),
        (Some(AccessKind::SignIn), ..) => Some(Access::SignIn),
        (None, ..) => None,
    };
    caller.change(state, plan, SetVisitorAccess { scope, access }).await
}
