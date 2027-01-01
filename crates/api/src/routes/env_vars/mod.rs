//! Many env vars at once, and who gets one. The rest is with the other routes of a service.

use axum::extract::{Path, State};
use podnest_actions::{
    Ref,
    areas::{
        deploys::scopes,
        env_vars::{PasteEnvVars, ShareEnvVar},
        services::Found,
    },
};
use podnest_core::Secret;
use podnest_db::kinds::ScopeType;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes, later::Id,
};

#[derive(Deserialize, ToSchema)]
pub struct PastedEnvVar {
    pub name: String,
    #[schema(value_type = String)]
    pub value: Secret,
}

#[derive(Deserialize, ToSchema)]
pub struct PastedEnvVars {
    pub vars: Vec<PastedEnvVar>,
    /// Whether those that are already there get the new value. Otherwise one of them stops all
    #[serde(default)]
    pub replace: bool,
    /// The service by default. Its project or team shares them with all services in it
    pub scope_type: Option<ScopeType>,
    /// Nobody can read a secret value again. True by default. One that is there and secret stays so
    pub secret: Option<bool>,
    /// Whether the build sees the new ones too. True by default. Those that are there keep theirs
    pub build_time: Option<bool>,
}

pub fn routes() -> Routes {
    Routes::new().change::<PasteEnvVars>(routes!(paste)).change::<ShareEnvVar>(routes!(share))
}

/// Set many env vars at once, such as an updated `.env` file
///
/// All of them are saved or none, and one undo takes all back. Values that come from a database or a
/// secret store stay as they are, and `warnings` of a look first (`?plan=true`) name them.
#[utoipa::path(post, path = "/services/{id}/env-vars/paste", operation_id = "paste_env_vars",
    params(("id" = String, Path)), request_body = PastedEnvVars,
    responses((status = 200, body = Changed<Id>)))]
async fn paste(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<PastedEnvVars>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    let wanted = new.scope_type.unwrap_or(ScopeType::Service);
    let scope_id = scopes(&found).into_iter().find(|(kind, _)| *kind == wanted);
    let scope_id = scope_id.map(|(_, id)| id.to_owned()).unwrap_or(id);
    let vars = new.vars.into_iter().map(|var| (var.name, var.value));
    let mut action = PasteEnvVars::new(wanted, scope_id, vars);
    action.replace = new.replace;
    action.secret = new.secret.unwrap_or(true);
    action.build_time = new.build_time.unwrap_or(true);
    caller.change(&state, plan, action).await
}

#[derive(Deserialize, ToSchema)]
pub struct WhoGetsIt {
    /// Of this service
    pub scope_type: ScopeType,
}

/// Share an env var with an environment, project or team, or give it to only one service
///
/// Its value stays hidden.
#[utoipa::path(post, path = "/services/{id}/env-vars/{item}/share", operation_id = "share_env_var",
    params(("id" = String, Path), ("item" = String, Path)), request_body = WhoGetsIt,
    responses((status = 200, body = Changed<Id>)))]
async fn share(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(WhoGetsIt { scope_type }): Body<WhoGetsIt>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    let scope_id = scopes(&found).into_iter().find(|(kind, _)| *kind == scope_type);
    let scope_id = scope_id.map(|(_, id)| id.to_owned()).unwrap_or(id);
    caller.change(&state, plan, ShareEnvVar { id: item, scope_type, scope_id }).await
}
