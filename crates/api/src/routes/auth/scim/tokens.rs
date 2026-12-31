//! `/scim-tokens`: an Owner makes one and gives it to the company's login provider.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::scim::{CreateScimToken, DeleteScimToken, MadeToken, ScimRef},
};
use podnest_db::{
    entities::scim_tokens,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    guard,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes(routes: Routes) -> Routes {
    routes
        .read(routes!(list))
        .change::<CreateScimToken>(routes!(create))
        .change::<DeleteScimToken>(routes!(delete))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ScimToken {
    pub id: String,
    pub team_id: String,
    /// Not older than five minutes behind.
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewScimToken {
    pub team_id: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct MadeScimToken {
    pub id: String,
    /// Shown only this once.
    pub token: String,
}

/// Tokens for SCIM
#[utoipa::path(get, path = "/scim-tokens", operation_id = "list_scim_tokens", params(PageQuery),
    responses((status = 200, body = Page<ScimToken>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<ScimToken>> {
    let rows = scim_tokens::Entity::find()
        .filter(scim_tokens::Column::TeamId.is_in(caller.access.team_ids()));
    let show = |row: scim_tokens::Model| {
        let target = Target {
            team_id: row.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "token",
            id: Some(row.id.clone()),
        };
        let token = ScimToken { id: row.id, team_id: row.team_id, last_used_at: row.last_used_at };
        caller.access.allows("sso.read", &target).then_some(token)
    };
    let id_of = |row: &scim_tokens::Model| row.id.clone();
    let db = state.cx.db.read();
    let order = Order::OldestFirst;
    Ok(Json(page.read(db, rows, scim_tokens::Column::Id, order, id_of, show).await?))
}

/// Create a token for SCIM
#[utoipa::path(post, path = "/scim-tokens", operation_id = "create_scim_token",
    request_body = NewScimToken, responses((status = 200, body = Changed<MadeScimToken>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewScimToken>,
) -> Result<ChangeAnswer<MadeToken>, ApiError> {
    let token = guard::new_token("scim_")?;
    let hash = guard::hash_token(&token);
    caller.change(&state, plan, CreateScimToken::new(new.team_id, token.into(), hash)).await
}

/// Delete a token for SCIM. The people it sent stay
#[utoipa::path(delete, path = "/scim-tokens/{id}", operation_id = "delete_scim_token",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ScimRef>, ApiError> {
    caller.change(&state, plan, DeleteScimToken { id }).await
}
