//! Messages from outside. Each one is checked by its own signature or token.
//!
//! Anyone on the internet can send one, so a message is only read as far as needed to refuse it.

use std::time::Duration;

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, Method},
};
use podnest_actions::{
    Actor,
    areas::{
        connections::{open, read_settings},
        git::{Pushed, received},
        previews::{self, Pull},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::connections,
    kinds::ConnectionKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::git::{GitHost, HookEvent, PullRequest, PushTarget};
use serde::{Deserialize, Serialize};
use tokio::{sync::Semaphore, time::timeout};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Routes, guard::address, later};

/// Large pushes list every changed file. GitHub sends up to 25 MB, but a small server has little
/// memory. A push that is not read is found by the regular look at each branch.
const LARGEST: usize = 10 * 1024 * 1024;
const LONGEST: Duration = Duration::from_secs(10);
/// How many are read at once, so that they never fill the memory.
static READING: Semaphore = Semaphore::const_new(4);

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Received {
    /// Whether something here follows this repository and branch
    pub accepted: bool,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(from_github)).read(routes!(from_git_host)).planned([
        later::act::<Received>(Method::POST, "/hooks/deploy/{token}", "Start a deploy"),
        later::act::<Received>(Method::POST, "/hooks/build/{deploy}", "An image built on GitHub"),
    ])
}

/// A message from GitHub, sent by the app that was made for this install
#[utoipa::path(post, path = "/hooks/github", operation_id = "github_hook",
    responses((status = 200, body = Received)))]
async fn from_github(State(state): State<AppState>, request: Request) -> Answer<Received> {
    let (headers, actor, body) = split(request);
    let app = headers.get("x-github-hook-installation-target-id");
    let app = app.and_then(|id| id.to_str().ok()).ok_or_else(refused)?;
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
    accept(&state, &actor, &headers, rows, body).await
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
    let row = connections::Entity::find_by_id(id)
        .filter(connections::Column::Kind.eq(ConnectionKind::Git))
        .one(state.cx.db.read())
        .await?;
    accept(&state, &actor, &headers, row.into_iter().collect(), body).await
}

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
        "This message is not signed with the hook secret of a connection. Check that both sides \
         have the same secret.",
    )
}

async fn accept(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    rows: Vec<connections::Model>,
    body: Body,
) -> Answer<Received> {
    if rows.is_empty() {
        return Err(refused().into());
    }
    let _reading = timeout(LONGEST, READING.acquire()).await.map_err(|_| Error::TooMany)?;
    let body =
        timeout(LONGEST, to_bytes(body, LARGEST)).await.ok().and_then(Result::ok).ok_or_else(
            || Error::invalid("body", "The message is too large or came too slowly."),
        )?;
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
        match event {
            Some(HookEvent::Push(push)) => {
                if let PushTarget::Branch(branch) = push.target {
                    let (repo, commit, message) = (push.repo, push.commit, push.message);
                    let pushed = Pushed { repo, branch, commit, message };
                    services += received(&state.cx, actor, &row, &pushed).await?;
                }
            }
            Some(HookEvent::PullRequest(pull)) => {
                services += previews::received(&state.cx, actor, &row, &pull_of(pull)).await?;
            }
            None => {}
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
        author: None,
        from_repo: None,
        changed_at: None,
    }
}
