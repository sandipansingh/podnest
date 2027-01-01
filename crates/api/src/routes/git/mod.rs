//! What a connection to a Git host can see, and connecting GitHub. The connections themselves are
//! in `routes/connections`.

mod github;
mod webhooks;
mod workflow;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    connections::{open, target_of},
    git::health,
};
use podnest_core::{Error, Result};
use podnest_db::{entities::connections, sea_orm::EntityTrait};
use podnest_integrations::git::GitHost;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Page, Query, Routes, routes::connections::room};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Repo {
    /// The host's full name for it, such as `acme/shop`. A service's `source.repo` takes this
    pub name: String,
    /// Empty if the repository has no commit yet
    pub default_branch: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Branch {
    pub name: String,
    /// Its newest commit
    pub commit_sha: String,
}

pub fn routes() -> Routes {
    let routes = Routes::new().read(routes!(list_repos)).read(routes!(list_branches));
    webhooks::routes(workflow::routes(github::routes(routes)))
}

async fn find(state: &AppState, caller: &Caller, id: &str) -> Result<connections::Model> {
    let row = connections::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let row = row.ok_or_else(|| Error::not_found("connection"))?;
    caller.require("connections.read", &target_of(&row.team_id, &row.id))?;
    Ok(row)
}

/// Repositories that a connection to a Git host can read, asked from the host itself
#[utoipa::path(get, path = "/connections/{id}/repos", operation_id = "list_repos",
    params(("id" = String, Path)), responses((status = 200, body = Page<Repo>)))]
async fn list_repos(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<Repo>> {
    let row = find(&state, &caller, &id).await?;
    let asked = async { open::<dyn GitHost>(&state.cx, &row).await?.repos().await };
    let repos = room::ask(&row.team_id, room::LONGEST_LIST, asked).await;
    health::answered(&state.cx, &row, &repos).await?;
    let repos = repos?;
    let mut items: Vec<_> = repos
        .into_iter()
        .map(|repo| Repo { name: repo.name, default_branch: repo.default_branch })
        .collect();
    items.sort_by_key(|repo| repo.name.to_lowercase());
    Ok(Json(Page { items, next: None }))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfRepo {
    /// The name that `GET /connections/{id}/repos` gives, such as `acme/shop`.
    repo: String,
}

/// Branches of a repository, asked from the host itself
#[utoipa::path(get, path = "/connections/{id}/branches", operation_id = "list_branches",
    params(("id" = String, Path), OfRepo), responses((status = 200, body = Page<Branch>)))]
async fn list_branches(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(of): Query<OfRepo>,
) -> Answer<Page<Branch>> {
    let row = find(&state, &caller, &id).await?;
    let asked = async { open::<dyn GitHost>(&state.cx, &row).await?.branches(&of.repo).await };
    let branches = room::ask(&row.team_id, room::LONGEST_LIST, asked).await?;
    let branch = |branch: podnest_integrations::git::Branch| Branch {
        name: branch.name,
        commit_sha: branch.commit,
    };
    Ok(Json(Page { items: branches.into_iter().map(branch).collect(), next: None }))
}
