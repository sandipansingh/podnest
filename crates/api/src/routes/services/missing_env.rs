//! The env vars that the code of an app names, and that nobody set.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::env_vars::expected::missing;
use serde::Serialize;
use utoipa::ToSchema;

use super::env_vars_of;
use crate::{Answer, AppState, Caller};

/// What the code names in its example file, such as `.env.example`, and what is not set
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct MissingEnvVars {
    /// The name of the example file. Empty if the code has none, or if no deploy read it yet
    pub file: Option<String>,
    /// In the order of the file. Only a hint: the app may work without them
    pub names: Vec<String>,
}

/// The env vars in the example file of an app that are not set
///
/// It is the file of the newest deploy that read the code. Values in it are never kept.
#[utoipa::path(get, path = "/services/{id}/missing-env-vars", operation_id = "list_missing_env_vars",
    params(("id" = String, Path)), responses((status = 200, body = MissingEnvVars)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<MissingEnvVars> {
    let rows = env_vars_of(&state, &caller, &id).await?;
    let set = rows.iter().map(|row| row.name.as_str()).collect();
    let found = missing(&state.cx.db, &id, &set).await?;
    Ok(Json(MissingEnvVars { file: found.file, names: found.names }))
}
