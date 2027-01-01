//! The setting that lets Podnest search the public pages of an app for its secrets, and what it
//! found.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::{
        public_secrets::{PublicSecretsState, SetPublicSecrets, TRIES, blocker, is_on, seen},
        services::Found,
    },
};
use podnest_core::{Error, Result};
use podnest_db::kinds::ServiceKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetPublicSecrets>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublicSecrets {
    /// Off by default
    pub on: bool,
    /// Why it does nothing for this app. Also when it was switched on before the reason came
    pub cannot: Option<String>,
    /// What the search of the live version found. None if it was not searched yet
    pub search: Option<PublicSecretsSearch>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublicSecretsSearch {
    pub deploy_id: String,
    pub at: i64,
    /// Its page could not be read, so nobody knows
    pub failed: bool,
    /// How many files were searched
    pub files: u32,
    /// How many files were not searched, or only their start
    pub left_out: u32,
    /// How many secret env vars were not searched for, because the app has very many
    pub env_vars_left_out: u32,
    /// Whether visitors can read a secret
    pub found: bool,
    /// Where. None for those who may not see env vars. Never holds a value
    pub leaks: Option<Vec<PublicSecret>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublicSecret {
    /// The name of the env var
    pub env_var: String,
    /// The file on the site, such as `/assets/app.js`
    pub path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditPublicSecrets {
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublicSecretsSetting {
    pub on: bool,
}

/// Whether visitors of an app can read one of its secrets
#[utoipa::path(get, path = "/services/{id}/public-secrets", operation_id = "read_public_secrets",
    params(("id" = String, Path)), responses((status = 200, body = PublicSecrets)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PublicSecrets> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    let target = found.target();
    caller.require("services.read", &target)?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::not_found("app").into());
    }
    let sees_env = caller.access.allows("env_vars.read", &Target { id: None, ..target });
    let seen = seen(db, &id).await?.filter(|seen| {
        found.service.live_deploy_id.as_ref() == Some(&seen.deploy_id)
            && (seen.files > 0 || seen.tries >= TRIES)
    });
    let search = seen.map(|seen| PublicSecretsSearch {
        deploy_id: seen.deploy_id,
        at: seen.at_ms,
        failed: seen.files == 0,
        files: seen.files,
        left_out: seen.left_out,
        env_vars_left_out: seen.env_vars_left_out,
        found: !seen.leaks.is_empty(),
        leaks: sees_env.then(|| {
            let leaks = seen.leaks.into_iter();
            leaks.map(|leak| PublicSecret { env_var: leak.name, path: leak.path }).collect()
        }),
    });
    Ok(Json(PublicSecrets {
        on: is_on(db, &id).await?,
        cannot: blocker(&found.service).map(str::to_owned),
        search,
    }))
}

/// Let Podnest search the public pages of an app for its secrets, or stop that
///
/// It reads the page at `/` and the scripts and styles that it loads, once for each new version. It
/// only warns, and never holds up a deploy.
#[utoipa::path(put, path = "/services/{id}/public-secrets", operation_id = "set_public_secrets",
    params(("id" = String, Path)), request_body = EditPublicSecrets,
    responses((status = 200, body = Changed<PublicSecretsSetting>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditPublicSecrets>,
) -> Result<ChangeAnswer<PublicSecretsState>, ApiError> {
    caller.change(&state, plan, SetPublicSecrets { service_id, on: edit.on }).await
}
