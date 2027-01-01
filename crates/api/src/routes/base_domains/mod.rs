//! The base domain of a project or an environment, below which each of its apps has an address.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        base_domains::{Scope, SetBaseDomain, choices, chosen},
        services::Found,
    },
};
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
        .change::<SetBaseDomain>(routes!(set_of_project))
        .change::<SetBaseDomain>(routes!(set_of_environment))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BaseDomains {
    /// What the project chose
    pub project: Option<ChosenBase>,
    /// Its environments. One without a choice of its own uses that of the project, and a preview
    /// follows its app
    pub environments: Vec<EnvironmentBase>,
    /// The domains that you can choose: every active one with a star of this team's apps
    pub choices: Vec<BaseChoice>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct EnvironmentBase {
    pub environment_id: String,
    pub base: Option<ChosenBase>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChosenBase {
    pub domain_id: String,
    /// Without the star, such as `dev.shop.com`. Empty if it does not hold now, because the domain
    /// was deleted, leads to another place or went to another team
    pub host: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BaseChoice {
    pub domain_id: String,
    /// Without the star, such as `dev.shop.com`
    pub host: String,
    /// Only apps on this server get an address below it
    pub server_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewBaseDomain {
    /// One of the choices. Empty takes the base away
    pub domain_id: Option<String>,
}

/// The base domains of a project and its environments
#[utoipa::path(get, path = "/projects/{id}/base-domain", operation_id = "read_base_domains",
    params(("id" = String, Path)), responses((status = 200, body = BaseDomains)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<BaseDomains> {
    let db = state.cx.db.read();
    let target = Scope::Project(id.clone()).target(db).await?;
    caller.require("projects.read", &target)?;
    let all = choices(db, &target.team_id).await?;
    let show = |domain_id: Option<String>| {
        domain_id.map(|domain_id| ChosenBase {
            host: all.iter().find(|one| one.domain_id == domain_id).map(|one| one.host.clone()),
            domain_id,
        })
    };
    let rows = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&*id))
        .filter(environments::Column::DeletedAt.is_null())
        .order_by_asc(environments::Column::Id);
    let mut environments = Vec::new();
    for row in rows.all(db).await? {
        let base = show(chosen(db, &row.id).await?);
        environments.push(EnvironmentBase { environment_id: row.id, base });
    }
    let project = show(chosen(db, &id).await?);
    let mut choices = Vec::new();
    for one in all {
        // The same right that choosing it takes.
        let place = Found::find(db, &one.service_id).await?.place;
        if caller.require("domains.update", &place.target("domain", &one.domain_id)).is_ok() {
            choices.push(BaseChoice {
                domain_id: one.domain_id,
                host: one.host,
                server_id: one.server_id,
            });
        }
    }
    Ok(Json(BaseDomains { project, environments, choices }))
}

/// Give all apps of a project a name below a domain
///
/// Each app gets `<its short name>.<base>`, next to its free address, and so do its previews.
#[utoipa::path(put, path = "/projects/{id}/base-domain", operation_id = "set_project_base_domain",
    params(("id" = String, Path)), request_body = NewBaseDomain,
    responses((status = 200, body = Changed<Id>)))]
async fn set_of_project(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewBaseDomain>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = SetBaseDomain { scope: Scope::Project(id), domain_id: new.domain_id };
    caller.change(&state, plan, action).await
}

/// Give all apps of an environment a name below a domain
///
/// This wins over the base domain of the project.
#[utoipa::path(put, path = "/environments/{id}/base-domain",
    operation_id = "set_environment_base_domain",
    params(("id" = String, Path)), request_body = NewBaseDomain,
    responses((status = 200, body = Changed<Id>)))]
async fn set_of_environment(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewBaseDomain>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = SetBaseDomain { scope: Scope::Environment(id), domain_id: new.domain_id };
    caller.change(&state, plan, action).await
}
