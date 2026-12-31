//! A project as plain Docker Compose files, for people who leave Podnest.

use std::collections::BTreeMap;

use axum::{
    extract::{Path, State},
    http::{HeaderName, header::CACHE_CONTROL},
};
use podnest_actions::areas::compose_export::{self, ExportProject, Including};
use podnest_core::Result;
use podnest_db::entities::projects;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query};

/// One folder for each environment, and a README. Secret values are only named, in `.env.example`.
#[derive(Serialize, ToSchema)]
pub struct ComposeFiles {
    /// The text of each file by its path, such as `production/compose.yaml`
    pub files: BTreeMap<String, String>,
}

/// Whoever wants the files must be allowed to see all of the project, as in `podnest_file::write`.
pub async fn write(
    state: &AppState,
    caller: &Caller,
    project: projects::Model,
) -> Result<ComposeFiles> {
    // It can show env vars of the project and the team, as each service's list of them does.
    caller.require("env_vars.read", &super::target(&project))?;
    let places = compose_export::places(state.cx.db.read(), &project).await?;
    for place in &places {
        for permission in compose_export::NEEDS {
            caller.require(permission, &place.target("environment", &place.environment.id))?;
        }
    }
    let files = compose_export::export(&state.cx, &places, Including::default()).await?;
    Ok(ComposeFiles { files })
}

#[derive(Deserialize, ToSchema)]
pub struct ExportEverything {
    /// Whether to add a file `.env` with all secret values. Only a signed-in person can ask for it.
    #[serde(default)]
    pub with_secrets: bool,
}

/// Export a project with its Compose projects
///
/// Plain Docker Compose files, also of Compose projects and one-click services. Someone may have
/// typed a password into those, so an AI is refused, and the history says who took the files.
#[utoipa::path(post, path = "/projects/{id}/export", operation_id = "export_everything",
    params(("id" = String, Path)), request_body = ExportEverything,
    responses((status = 200, body = Changed<ComposeFiles>)))]
pub async fn export_everything(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(wanted): Body<ExportEverything>,
) -> Result<([(HeaderName, &'static str); 1], ChangeAnswer<ComposeFiles>), ApiError> {
    let secrets = wanted.with_secrets;
    let action = ExportProject::new(&caller.actor, &id, secrets)?;
    let answer = match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { audit_event_id, .. }) => {
            let files = compose_export::everything(&state.cx, &id, secrets).await?;
            ChangeAnswer::Done(Changed { value: ComposeFiles { files }, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    };
    Ok(([(CACHE_CONTROL, "no-store")], answer))
}
