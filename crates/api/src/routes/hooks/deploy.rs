//! Secret addresses that start a deploy of a service, each with its own token.

use std::time::Duration;

use axum::{
    Json,
    body::Body as Raw,
    extract::{Path, Request, State},
};
use http_body_util::{BodyExt, Limited};
use podnest_actions::{
    Actor, ActorKind, Ref,
    areas::{
        deploys::{CreateDeploy, LONGEST_MESSAGE, LetHookChoose, choosers, message, tag_of},
        git::deploy_hooks::{CreateDeployHook, DeleteDeployHook},
        services::{Found, SourceSpec},
    },
    run,
};
use podnest_core::Error;
use podnest_db::{
    entities::deploy_hooks,
    kinds::{DeployTrigger, SourceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::timeout;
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
    /// Whether the program that calls it may choose the commit, or the tag of the image. Off by
    /// default
    #[serde(default)]
    pub may_choose: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeployHook {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditDeployHook {
    /// Whether the program that calls it may choose the commit, or the tag of the image
    pub may_choose: bool,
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
        .change::<LetHookChoose>(routes!(edit))
        .change::<DeleteDeployHook>(routes!(delete))
}

/// Ours are short. Everything larger is the message of another program.
const LARGEST: usize = 64 * 1024;
const LONGEST: Duration = Duration::from_secs(10);

/// What the caller may say about the deploy.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Wish {
    message: Option<String>,
    commit: Option<String>,
    tag: Option<String>,
}

/// What was sent to a deploy hook. Most programs send their own messages, which mean nothing here.
#[derive(Debug, Default, PartialEq, Eq)]
struct Said {
    wish: Wish,
    /// The tag that Docker Hub has just got.
    pushed: Option<String>,
}

impl Said {
    async fn read(body: Raw) -> Result<Self, Error> {
        let whole = Limited::new(body, LARGEST).collect();
        match timeout(LONGEST, whole).await {
            Ok(Ok(whole)) => Ok(Self::of(&whole.to_bytes())),
            Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => Ok(Self::default()),
            // It may have named a version, so the newest one would be wrong.
            _ => Err(Error::invalid("body", "The message did not arrive as a whole.")),
        }
    }

    fn of(body: &[u8]) -> Self {
        let Ok(body) = serde_json::from_slice::<Value>(body) else { return Self::default() };
        let pushed = body["push_data"]["tag"].as_str().map(str::to_owned);
        let mut wish: Wish = serde_json::from_value(body).unwrap_or_default();
        for field in [&mut wish.message, &mut wish.commit, &mut wish.tag] {
            // A script that has no value sends an empty one.
            *field = field.take().filter(|text| !text.trim().is_empty());
        }
        // A commit's message can be long, and a deploy should not fail because of it.
        wish.message = wish.message.map(|text| {
            let seen = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
            text.trim().chars().filter(seen).take(LONGEST_MESSAGE).collect()
        });
        Self { wish, pushed }
    }
}

/// Start a deploy of the newest commit, also if an older one was chosen before. The secret address
/// is the only thing it needs, and it works until someone deletes the hook
///
/// It can get `{ "message": "…" }`, which the list of deploys shows. If a person allowed the hook to
/// choose the version, also `commit`, which must be on the branch of the app, or `tag`, which
/// replaces the tag of the app's image for good. Any other message counts as none. If Docker Hub
/// tells about a tag that the app does not use, nothing happens
#[utoipa::path(post, path = "/hooks/deploy/{token}", operation_id = "deploy_hook",
    params(("token" = String, Path)), responses((status = 200, body = Received)))]
async fn from_hook(
    State(state): State<AppState>,
    Path(token): Path<String>,
    request: Request,
) -> Answer<Received> {
    let (parts, body) = request.into_parts();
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

    let Said { wish, pushed } = Said::read(body).await?;
    if let Some(pushed) = pushed {
        let source = SourceSpec::find(db, &hook.service_id).await?;
        let image = source.filter(|source| source.kind == SourceKind::Image);
        let image = image.and_then(|source| source.repo);
        if image.as_deref().and_then(tag_of).is_some_and(|tag| tag != pushed) {
            return Ok(Json(Received { accepted: false }));
        }
    }
    let chosen = wish.commit.is_some() || wish.tag.is_some();
    if chosen && !choosers(db, &hook.service_id).await?.contains(&hook.id) {
        let why = "This deploy hook may not choose the version. Somebody has to allow it in the \
                   settings of the app first.";
        return Err(Error::conflict(why).into());
    }
    if wish.commit.is_some() && wish.tag.is_some() {
        return Err(Error::invalid("tag", "Send a commit or a tag, not both.").into());
    }

    // It replaces one that still waits, because that one has the settings from before.
    let ip = Some(guard::address(&parts)).filter(|ip| !ip.is_unspecified());
    let mut action = CreateDeploy::new(hook.service_id, wish.commit).with_tag(wish.tag);
    action.commit_message = message(wish.message)?;
    action.trigger = DeployTrigger::Api;
    run(&state.cx, &Actor { ip, ..Actor::system(hook.id) }, action).await?;
    state.engine.wake();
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
    let choosers = choosers(db, &id).await?;
    let rows = deploy_hooks::Entity::find()
        .filter(deploy_hooks::Column::ServiceId.eq(id))
        .order_by_asc(deploy_hooks::Column::Id)
        .all(db)
        .await?;
    let show = |row: deploy_hooks::Model| DeployHook {
        may_choose: choosers.contains(&row.id),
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

/// Let a deploy hook choose the version, or not any more
#[utoipa::path(put, path = "/services/{id}/deploy-hooks/{item}",
    operation_id = "edit_deploy_hook",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditDeployHook,
    responses((status = 200, body = Changed<Id>)))]
async fn edit(
    State(state): State<AppState>,
    caller: Caller,
    Path((service, id)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditDeployHook>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    belongs(&state, &service, &id).await?;
    caller.change(&state, plan, LetHookChoose { id, may_choose: edit.may_choose }).await
}

async fn belongs(state: &AppState, service: &str, id: &str) -> Result<(), Error> {
    let row = deploy_hooks::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    if row.is_none_or(|row| row.service_id != service) {
        return Err(Error::not_found("deploy hook"));
    }
    Ok(())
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
    belongs(&state, &service, &id).await?;
    caller.change(&state, plan, DeleteDeployHook { id }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_words_mean_something() {
        let none = Said::default();
        for body in ["", "hello", "[1]", "{}", "3", r#"{ "tag": "v2", "event": "push" }"#] {
            assert_eq!(Said::of(body.as_bytes()), none, "{body}");
        }
        let empty = r#"{ "message": " ", "commit": "", "tag": null }"#;
        assert_eq!(Said::of(empty.as_bytes()), none);
        let said = Said::of(br#"{ "message": " Release\r\n4\u0000 ", "tag": "v2" }"#);
        assert_eq!(said.wish.message.as_deref(), Some("Release\n4"));
        assert_eq!(said.wish.tag.as_deref(), Some("v2"));
        let long = serde_json::json!({ "message": "\u{e4}".repeat(5000) }).to_string();
        let long = Said::of(long.as_bytes()).wish.message.unwrap();
        assert_eq!(long.chars().count(), LONGEST_MESSAGE);

        let hub = br#"{ "push_data": { "tag": "v3" }, "repository": { "repo_name": "a/b" } }"#;
        assert_eq!(Said::of(hub), Said { pushed: Some("v3".into()), ..none });
    }
}
