//! The SSH key of an app or Compose project, for one private repository at any Git host.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        deploy_keys::{CreateDeployKey, DeleteDeployKey, ForgetHostKey, PublicKey, of, why_not},
        servers::fingerprint,
        services::{Found, SourceSpec},
    },
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes, later::Id,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DeployKeyState {
    /// Why this service cannot have a deploy key. Empty if it can
    pub cannot: Option<String>,
    /// Empty if there is none yet
    pub key: Option<ShownDeployKey>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ShownDeployKey {
    /// The line to add at the Git host. The private half is never shown
    pub public_key: String,
    /// Such as `SHA256:…`, as many Git hosts show it
    pub fingerprint: String,
    /// The only address it is used for
    pub repo: String,
    /// Whether the service has this address now. If not, it needs a new key
    pub fits: bool,
    /// The fingerprint of the Git server's own key, remembered at the first connection. Empty
    /// before that
    pub server_fingerprint: Option<String>,
    pub made_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NewDeployKey {
    /// The line to add at the Git host
    pub public_key: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<CreateDeployKey>(routes!(create))
        .change::<DeleteDeployKey>(routes!(remove))
        .change::<ForgetHostKey>(routes!(forget_host))
}

/// The public half of the deploy key of a service, and which server it is for
#[utoipa::path(get, path = "/services/{id}/deploy-key", operation_id = "read_deploy_key",
    params(("id" = String, Path)), responses((status = 200, body = DeployKeyState)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<DeployKeyState> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let source = SourceSpec::find(db, &id).await?;
    let key = match of(db, &id).await? {
        None => None,
        Some(key) => Some(ShownDeployKey {
            fingerprint: fingerprint(&key.public_key)?,
            fits: source.as_ref().is_some_and(|source| key.is_for(source)),
            server_fingerprint: key.host_key.as_deref().map(fingerprint).transpose()?,
            public_key: key.public_key,
            repo: key.repo,
            made_at: key.made_at,
        }),
    };
    let cannot = why_not(&found.place, source.as_ref()).map(str::to_owned);
    Ok(Json(DeployKeyState { cannot, key }))
}

/// Make a deploy key for the SSH address that a service has now
///
/// Add the public key at the Git host, for this one repository and only for reading. Podnest keeps
/// the private half sealed.
#[utoipa::path(post, path = "/services/{id}/deploy-key", operation_id = "create_deploy_key",
    params(("id" = String, Path)), responses((status = 200, body = Changed<NewDeployKey>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<PublicKey>, ApiError> {
    caller.change(&state, plan, CreateDeployKey { service_id: id }).await
}

/// Remove the deploy key of a service
///
/// Remove it at the Git host too. Only then it opens nothing any more.
#[utoipa::path(delete, path = "/services/{id}/deploy-key", operation_id = "delete_deploy_key",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteDeployKey { service_id: id }).await
}

/// Accept the key that the Git server shows next
///
/// For a server that was set up again. Ask whoever runs it first: somebody between it and Podnest
/// could show another key too.
#[utoipa::path(post, path = "/services/{id}/deploy-key/forget-server",
    operation_id = "forget_git_server_key",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn forget_host(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ForgetHostKey { service_id: id }).await
}
