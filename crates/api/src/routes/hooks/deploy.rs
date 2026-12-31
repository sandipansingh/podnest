//! Secret addresses that start a deploy of a service, each with its own token.

use axum::{
    Json,
    extract::{Path, Request, State},
};
use podnest_actions::{
    Actor, ActorKind, Ref,
    areas::{
        deploys::CreateDeploy,
        git::deploy_hooks::{CreateDeployHook, DeleteDeployHook},
        services::Found,
    },
    run,
};
use podnest_core::Error;
use podnest_db::{
    entities::{deploy_hooks, deploys},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::Received;
use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    Routes, guard, later::Id,
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DeployHook {
    pub id: String,
    pub name: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeployHook {
    pub name: String,
}

// Without `Debug`, so that the token cannot end up in a log.
#[derive(Serialize, ToSchema)]
pub struct MadeDeployHook {
    pub id: String,
    /// Shown only this once. Without a domain for Podnest it starts with `/`
    pub url: String,
}

pub fn routes(routes: Routes) -> Routes {
    routes
        .read(routes!(from_hook))
        .read(routes!(list))
        .change::<CreateDeployHook>(routes!(create))
        .change::<DeleteDeployHook>(routes!(delete))
}

/// Start a deploy of the newest commit. The secret address is the only thing it needs
#[utoipa::path(post, path = "/hooks/deploy/{token}", operation_id = "deploy_hook",
    params(("token" = String, Path)), responses((status = 200, body = Received)))]
async fn from_hook(
    State(state): State<AppState>,
    Path(token): Path<String>,
    request: Request,
) -> Answer<Received> {
    let unknown = || Error::not_found("deploy hook");
    let db = state.cx.db.read();
    let hook = deploy_hooks::Entity::find()
        .filter(deploy_hooks::Column::TokenHash.eq(guard::hash_token(&token)))
        .one(db)
        .await?
        .ok_or_else(unknown)?;
    // The service may be in the bin.
    Found::find_active(db, &hook.service_id).await.map_err(|_| unknown())?;

    let tx = state.cx.db.begin_write().await?;
    deploy_hooks::Entity::update_many()
        .col_expr(deploy_hooks::Column::LastUsedAt, Expr::value(state.cx.clock.now_ms()))
        .filter(deploy_hooks::Column::Id.eq(&hook.id))
        .exec(&*tx)
        .await?;
    tx.commit().await?;

    // One that has not started yet will take the newest commit as well.
    let last = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&hook.service_id))
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    let waits =
        last.is_some_and(|last| last.state == DeployState::Queued && last.commit_sha.is_none());
    if !waits {
        let (parts, _) = request.into_parts();
        let ip = Some(guard::address(&parts)).filter(|ip| !ip.is_unspecified());
        let mut action = CreateDeploy::new(hook.service_id, None);
        action.trigger = DeployTrigger::Api;
        run(&state.cx, &Actor { ip, ..Actor::system(hook.id) }, action).await?;
        state.engine.wake();
    }
    Ok(Json(Received { accepted: true }))
}

/// Addresses that start a deploy
#[utoipa::path(get, path = "/services/{id}/deploy-hooks", operation_id = "list_deploy_hooks",
    params(("id" = String, Path)), responses((status = 200, body = Page<DeployHook>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Page<DeployHook>> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let rows = deploy_hooks::Entity::find()
        .filter(deploy_hooks::Column::ServiceId.eq(id))
        .order_by_asc(deploy_hooks::Column::Id)
        .all(db)
        .await?;
    let show = |row: deploy_hooks::Model| DeployHook {
        id: row.id,
        name: row.name,
        last_used_at: row.last_used_at,
    };
    Ok(Json(Page { items: rows.into_iter().map(show).collect(), next: None }))
}

/// Create a deploy hook. An AI cannot do this, because the address is shown only once
#[utoipa::path(post, path = "/services/{id}/deploy-hooks", operation_id = "create_deploy_hook",
    params(("id" = String, Path)), request_body = NewDeployHook,
    responses((status = 200, body = Changed<MadeDeployHook>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDeployHook>,
) -> Result<ChangeAnswer<MadeDeployHook>, ApiError> {
    if caller.actor.kind == ActorKind::Mcp {
        let message = "A person has to make a deploy hook, because its address is shown only once.";
        return Err(Error::conflict(message).into());
    }
    let token = guard::new_token("")?;
    let action = CreateDeployHook::new(id, new.name, guard::hash_token(&token));
    let domain = state.config.dashboard_domain.as_ref();
    let start = domain.map(|domain| format!("https://{domain}")).unwrap_or_default();
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let url = format!("{start}{BASE}/hooks/deploy/{token}");
            let value = MadeDeployHook { id: value.id, url };
            ChangeAnswer::Done(Changed { value, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}

/// Delete a deploy hook. Its address stops working at once
#[utoipa::path(delete, path = "/services/{id}/deploy-hooks/{item}",
    operation_id = "delete_deploy_hook",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((service, id)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let row = deploy_hooks::Entity::find_by_id(&id).one(state.cx.db.read()).await?;
    if row.is_none_or(|row| row.service_id != service) {
        return Err(Error::not_found("deploy hook").into());
    }
    caller.change(&state, plan, DeleteDeployHook { id }).await
}
