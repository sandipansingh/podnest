//! API keys for the CLI, the MCP server and scripts.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind,
    areas::keys::{CreateApiKey, DeleteApiKey, DeleteOwnApiKey, EditApiKey, KeyRef, target},
};
use podnest_core::Error;
use podnest_db::{
    entities::api_keys,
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

/// Tools that look for leaked secrets find keys by this.
const PREFIX: &str = "pod_";

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(current))
        .read(routes!(read))
        .change::<CreateApiKey>(routes!(create))
        .change::<EditApiKey>(routes!(edit))
        .change::<DeleteApiKey>(routes!(delete))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKey {
    pub id: String,
    pub team_id: String,
    /// Whose key it is. It can never do more than this person.
    pub user_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    /// Empty means every project of the team.
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

impl From<api_keys::Model> for ApiKey {
    fn from(row: api_keys::Model) -> Self {
        Self {
            id: row.id,
            team_id: row.team_id,
            user_id: row.user_id,
            name: row.name,
            permissions: serde_json::from_value(row.permissions.0).unwrap_or_default(),
            project_id: row.project_id,
            expires_at: row.expires_at,
            last_used_at: row.last_used_at,
        }
    }
}

/// Everyone in the team sees their own keys, so that they can delete one.
fn require_read(caller: &Caller, key: &api_keys::Model) -> Result<(), Error> {
    let own = caller.person().is_ok_and(|person| person == key.user_id);
    if own && caller.access.sees_team(&key.team_id) {
        return Ok(());
    }
    caller.require("api_keys.read", &target(key))
}

/// API keys of your teams
#[utoipa::path(get, path = "/api-keys", operation_id = "list_api_keys", params(PageQuery),
    responses((status = 200, body = Page<ApiKey>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<ApiKey>> {
    let rows =
        api_keys::Entity::find().filter(api_keys::Column::TeamId.is_in(caller.access.team_ids()));
    let show = |key: api_keys::Model| require_read(&caller, &key).is_ok().then(|| key.into());
    let db = state.cx.db.read();
    let id_of = |key: &api_keys::Model| key.id.clone();
    let page = page.read(db, rows, api_keys::Column::Id, Order::OldestFirst, id_of, show).await?;
    Ok(Json(page))
}

/// The API key that sends this request
#[utoipa::path(get, path = "/api-keys/current", operation_id = "read_current_api_key",
    responses((status = 200, body = ApiKey)))]
async fn current(State(state): State<AppState>, caller: Caller) -> Answer<ApiKey> {
    match caller.actor.kind {
        ActorKind::ApiKey | ActorKind::Mcp => {
            Ok(Json(find(&state, &caller.actor.id).await?.into()))
        }
        _ => Err(not_found().into()),
    }
}

/// One API key
#[utoipa::path(get, path = "/api-keys/{id}", operation_id = "read_api_key",
    params(("id" = String, Path)), responses((status = 200, body = ApiKey)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ApiKey> {
    let key = find(&state, &id).await?;
    require_read(&caller, &key)?;
    Ok(Json(key.into()))
}

// A mistyped limit must not give a key without one.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewApiKey {
    pub team_id: String,
    pub name: String,
    /// Such as `deploys.create`, `projects.*` or `*.read`. Only what you may do yourself.
    pub permissions: Vec<String>,
    /// Leave it out for every project of the team.
    pub project_id: Option<String>,
    /// Leave it out for a key that does not expire.
    pub expires_at: Option<i64>,
}

// Without `Debug`, so that the token cannot end up in a log.
#[derive(Serialize, ToSchema)]
pub struct MadeApiKey {
    pub id: String,
    /// Shown only this once
    pub token: String,
}

/// Create an API key
///
/// Only a signed-in person can do this, not a key.
#[utoipa::path(post, path = "/api-keys", operation_id = "create_api_key",
    request_body = NewApiKey, responses((status = 200, body = Changed<MadeApiKey>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewApiKey>,
) -> Result<ChangeAnswer<MadeApiKey>, ApiError> {
    let token = guard::new_token(PREFIX)?;
    let hash = guard::hash_token(&token);
    let mut action =
        CreateApiKey::new(new.team_id, caller.person()?, new.name, new.permissions, hash);
    action.project_id = new.project_id;
    action.expires_at = new.expires_at;
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let value = MadeApiKey { id: value.id, token };
            ChangeAnswer::Done(Changed { value, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = EditApiKey)]
#[serde(deny_unknown_fields)]
pub struct EditApiKeyBody {
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

/// Change your own API key
///
/// Only a signed-in person can do this, not a key.
#[utoipa::path(patch, path = "/api-keys/{id}", operation_id = "change_api_key",
    params(("id" = String, Path)), request_body = EditApiKeyBody,
    responses((status = 200, body = Changed<Id>)))]
async fn edit(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditApiKeyBody>,
) -> Result<ChangeAnswer<KeyRef>, ApiError> {
    caller.person()?;
    let key = find(&state, &id).await?;
    if !caller.access.sees_team(&key.team_id) {
        return Err(not_found().into());
    }
    let action = EditApiKey { id, name: edit.name, permissions: edit.permissions };
    caller.change(&state, plan, action).await
}

/// Delete an API key
///
/// It stops working at once. Your own needs no permission.
#[utoipa::path(delete, path = "/api-keys/{id}", operation_id = "delete_api_key",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<KeyRef>, ApiError> {
    let key = find(&state, &id).await?;
    if caller.person().is_ok_and(|person| person == key.user_id) {
        return caller.change(&state, plan, DeleteOwnApiKey { id }).await;
    }
    caller.change(&state, plan, DeleteApiKey { id }).await
}

async fn find(state: &AppState, id: &str) -> Result<api_keys::Model, Error> {
    let key = api_keys::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    key.ok_or_else(not_found)
}

fn not_found() -> Error {
    Error::not_found("API key")
}
