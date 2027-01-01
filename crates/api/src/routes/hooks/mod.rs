//! Messages from outside. Each one is checked by its own signature or token.
//!
//! Anyone on the internet can send one, so a message is only read as far as needed to refuse it.

mod build;
mod deploy;
mod reading;

use std::time::Duration;

use axum::{
    Json,
    body::Body,
    extract::{Path, Request, State},
    http::HeaderMap,
};
use podnest_actions::{
    Actor,
    areas::{
        connections::{open, read_settings},
        git::{Pushed, TAGS, health, received, renames},
        previews::{self, Pull},
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::connections,
    kinds::ConnectionKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::git::{GitHost, HookEvent, PullRequest, PushTarget, repo_of};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Routes, guard::address};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Received {
    /// Whether something here follows this repository, and this branch or tag
    pub accepted: bool,
}

pub fn routes() -> Routes {
    let routes = Routes::new().read(routes!(from_github)).read(routes!(from_git_host));
    deploy::routes(build::routes(routes))
}

/// A message from GitHub, sent by the app that was made for this install
#[utoipa::path(post, path = "/hooks/github", operation_id = "github_hook",
    responses((status = 200, body = Received)))]
async fn from_github(State(state): State<AppState>, request: Request) -> Answer<Received> {
    let (headers, actor, body) = split(request);
    let app = headers.get("x-github-hook-installation-target-id");
    let app = app.and_then(|id| id.to_str().ok()).unwrap_or_default();
    let all = connections::Entity::find()
        .filter(connections::Column::Kind.eq(ConnectionKind::Git))
        .filter(connections::Column::Provider.eq("github"))
        .all(state.cx.db.read())
        .await?;
    // Two teams may use the same app.
    let of_app = |row: &connections::Model| {
        read_settings(&state.cx.secrets, row).is_ok_and(|settings| {
            settings.get("app_id").is_some_and(|id| id.expose().trim() == app)
        })
    };
    let rows: Vec<_> = all.into_iter().filter(of_app).collect();
    accept(&state, &actor, &headers, app, rows, body).await
}

/// A message from another Git host
#[utoipa::path(post, path = "/hooks/git/{connection}", operation_id = "git_hook",
    params(("connection" = String, Path)), responses((status = 200, body = Received)))]
async fn from_git_host(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Answer<Received> {
    let (headers, actor, body) = split(request);
    let row = connections::Entity::find_by_id(&id)
        .filter(connections::Column::Kind.eq(ConnectionKind::Git))
        .one(state.cx.db.read())
        .await?;
    accept(&state, &actor, &headers, &id, row.into_iter().collect(), body).await
}

/// The host waits for an answer meanwhile, GitHub for ten seconds at most.
const ASK: Duration = Duration::from_secs(5);

/// Who sent it, for the history.
fn split(request: Request) -> (HeaderMap, Actor, Body) {
    let (parts, body) = request.into_parts();
    let ip = Some(address(&parts)).filter(|ip| !ip.is_unspecified());
    (parts.headers, Actor { ip, ..Actor::system("git") }, body)
}

/// The same answer whatever is wrong, so that nobody learns which connections there are.
fn refused() -> Error {
    Error::invalid(
        "signature",
        "This message is not signed with the hook secret of a connection, is larger than 10 MB, or \
         came too slowly. Check that both sides have the same secret.",
    )
}

/// `to` is what the message says it is for: an app or a connection.
async fn accept(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    to: &str,
    rows: Vec<connections::Model>,
    body: Body,
) -> Answer<Received> {
    // Also read if nothing fits. Otherwise a fast answer would tell that.
    let (body, _room) = reading::read(body, to, actor.ip).await?.ok_or_else(refused)?;
    let (mut signed, mut services) = (false, 0);
    for row in rows {
        let host = open::<dyn GitHost>(&state.cx, &row).await?;
        let event = match host.read_hook(headers, &body).await {
            Ok(event) => event,
            Err(Error::Invalid { field, .. })
                if ["signature", "token", "hook_secret"].contains(&&*field) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        signed = true;
        health::heard(&state.cx, &row).await?;
        if let Some((number, name)) = repo_of(&row.provider, &body) {
            let ask = async || {
                let asked = tokio::time::timeout(ASK, host.current_name(&number, &name)).await;
                asked.ok()?.ok()?
            };
            renames::seen(&state.cx, actor, &row, &number, &name, ask).await?;
        }
        match event {
            Some(HookEvent::Push(push)) => {
                let branch = match push.target {
                    PushTarget::Branch(branch) => branch,
                    PushTarget::Tag(tag) => format!("{TAGS}{tag}"),
                };
                let (repo, commit, message) = (push.repo, push.commit, push.message);
                let pushed = Pushed { repo, branch, commit, message };
                services += received(&state.cx, actor, &row, &pushed).await?;
                services += previews::pushed(&state.cx, &row, &pushed).await?;
            }
            Some(HookEvent::PullRequest(pull)) => {
                services += previews::received(&state.cx, actor, &row, &pull_of(pull)).await?;
            }
            // It may be about a deleted branch, whose preview has to go.
            None => services += previews::look_later(&state.cx, &row).await?,
        }
    }
    if !signed {
        return Err(refused().into());
    }
    if services > 0 {
        state.engine.wake();
    }
    Ok(Json(Received { accepted: services > 0 }))
}

fn pull_of(pull: PullRequest) -> Pull {
    Pull {
        repo: pull.repo,
        number: pull.number,
        title: pull.title,
        branch: pull.branch,
        commit: pull.commit,
        into: pull.into,
        from_fork: pull.from_fork,
        open: pull.open,
        author: pull.author,
        from_repo: pull.from_repo,
        changed_at: pull.changed_at,
        labels: pull.labels,
        relabeled: pull.relabeled,
        main: pull.main,
    }
}
