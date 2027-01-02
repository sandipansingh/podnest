//! API keys for the CLI, the MCP server and scripts.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind,
    areas::keys::{
        CreateApiKey, CreateTeamKey, DeleteApiKey, DeleteOwnApiKey, EditApiKey, KeyRef, target,
    },
};
use podnest_core::{Error, new_id};
use podnest_db::{
    entities::api_keys,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    guard,
    later::Id,
    list::{Order, PageQuery},
    routes::auth::password::Fresh,
};

/// Tools that look for leaked secrets find keys by this.
const PREFIX: &str = "pod_";

const SAVE_USE_EVERY: Duration = Duration::from_secs(60);

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(current))
        .read(routes!(read))
        .change::<CreateApiKey>(routes!(create))
        .change::<CreateTeamKey>(routes!(create_for_team))
        .change::<EditApiKey>(routes!(edit))
        .change::<DeleteApiKey>(routes!(delete))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiKey {
    pub id: String,
    pub team_id: String,
    /// Whose key it is. It can never do more than this person. Empty for a key of the team, which
    /// goes on working when its maker leaves.
    pub user_id: Option<String>,
    pub name: String,
    pub permissions: Vec<String>,
    /// Empty means every project of the team.
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    /// Risky changes with this key wait until a person approves them.
    pub for_ai: bool,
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
            for_ai: row.for_ai,
        }
    }
}

/// Everyone in the team sees their own keys, so that they can delete one.
fn require_read(caller: &Caller, key: &api_keys::Model) -> Result<(), Error> {
    let own = caller.person().is_ok_and(|person| key.user_id.as_deref() == Some(person));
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
    /// For an AI: its risky changes wait until a person approves them. It cannot be changed later.
    #[serde(default)]
    pub for_ai: bool,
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
    action.for_ai = new.for_ai;
    Ok(with_token(caller.change(&state, plan, action).await?, token))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = EditApiKey)]
#[serde(deny_unknown_fields)]
pub struct EditApiKeyBody {
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

/// Create an API key that belongs to the team
///
/// It depends on no person, and nobody can change it afterwards. It needs every right in the team
/// and a sign-in from the last 10 minutes.
#[utoipa::path(post, path = "/api-keys/for-team", operation_id = "create_team_api_key",
    request_body = NewApiKey, responses((status = 200, body = Changed<MadeApiKey>)))]
async fn create_for_team(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewApiKey>,
) -> Result<ChangeAnswer<MadeApiKey>, ApiError> {
    let token = guard::new_token(PREFIX)?;
    let action = CreateTeamKey {
        id: new_id("key"),
        token_hash: guard::hash_token(&token),
        team_id: new.team_id,
        name: new.name,
        permissions: new.permissions,
        project_id: new.project_id,
        expires_at: new.expires_at,
        for_ai: new.for_ai,
    };
    Ok(with_token(caller.change(&state, plan, action).await?, token))
}

fn with_token(answer: ChangeAnswer<KeyRef>, token: String) -> ChangeAnswer<MadeApiKey> {
    match answer {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let value = MadeApiKey { id: value.id, token };
            ChangeAnswer::Done(Changed { value, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    }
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
    if caller.person().is_ok_and(|person| key.user_id.as_deref() == Some(person)) {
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

/// Notes in the background that a key was used, at most once a minute. The request does not wait
/// for it, and if it cannot be saved, the next minute tries again.
pub(crate) fn save_use(state: &AppState, id: &str) {
    /// When each key was last noted. Only keys that work get here, so it stays small.
    static NOTED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

    let now = state.cx.clock.now_ms();
    {
        let mut noted = NOTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let noted = noted.get_or_insert_default();
        let start = now - SAVE_USE_EVERY.as_millis() as i64;
        if noted.get(id).is_some_and(|at| *at > start) {
            return;
        }
        // Forgets keys that were not used lately, such as deleted ones.
        noted.retain(|_, at| *at > start);
        noted.insert(id.to_owned(), now);
    }
    let (db, id) = (state.cx.db.clone(), id.to_owned());
    tokio::spawn(async move {
        let saved = async {
            let tx = db.begin_write().await?;
            api_keys::Entity::update_many()
                .col_expr(api_keys::Column::LastUsedAt, Expr::value(now))
                .filter(api_keys::Column::Id.eq(&id))
                .exec(&*tx)
                .await?;
            tx.commit().await
        };
        if let Err(error) = saved.await {
            tracing::warn!("could not save when the key {id} was last used: {error}");
        }
    });
}
