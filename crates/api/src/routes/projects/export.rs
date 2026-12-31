//! A project as a file, and a project from a file.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{Ref, Target, areas::imports::RunImport};
use podnest_core::Error;
use podnest_db::{
    entities::projects,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{
    compose_files::{self, ComposeFiles},
    podnest_file::{self, PodnestFile},
};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Podnest,
    Compose,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExportQuery {
    /// `podnest` for another Podnest, which is the default. `compose` for plain Docker Compose files.
    #[serde(default)]
    #[param(inline)]
    format: ExportFormat,
}

#[derive(Serialize, ToSchema)]
#[serde(untagged)]
pub enum Export {
    Podnest(PodnestFile),
    Compose(ComposeFiles),
}

/// Export a project
///
/// Secret env vars are in it by name, without their value. Data, domains and previews are not in it.
#[utoipa::path(get, path = "/projects/{id}/export", operation_id = "export_project",
    params(("id" = String, Path), ExportQuery), responses((status = 200, body = Export)))]
pub async fn export(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(query): Query<ExportQuery>,
) -> Answer<Export> {
    let project = projects::Entity::find_by_id(id)
        .filter(projects::Column::DeletedAt.is_null())
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("project"))?;
    caller.require("projects.read", &super::target(&project))?;
    Ok(Json(match query.format {
        ExportFormat::Podnest => {
            Export::Podnest(podnest_file::write(&state, &caller, project).await?)
        }
        ExportFormat::Compose => {
            Export::Compose(compose_files::write(&state, &caller, project).await?)
        }
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct ImportProject {
    pub team_id: String,
    /// Instead of the name in the file.
    pub name: Option<String>,
    /// What `GET /projects/{id}/export` gave. You can add the values of the secret env vars first.
    pub export: PodnestFile,
}

/// Import a project
///
/// Creates everything that is in the file, and deploys nothing. A look first (`?plan=true`) lists
/// it, with a note for everything that needs you.
#[utoipa::path(post, path = "/projects/import", operation_id = "import_project",
    request_body = ImportProject, responses((status = 200, body = Changed<Id>)))]
pub async fn import(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<ImportProject>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    // Before any work, so that nobody else can keep the server busy with it.
    let team = Target {
        team_id: new.team_id.clone(),
        project_id: None,
        environment_id: None,
        kind: "project",
        id: None,
    };
    caller.require("projects.create", &team)?;
    let mut file = new.export;
    if let Some(name) = new.name {
        file.name = name;
    }
    let action = RunImport::new(new.team_id, podnest_file::read(file)?);
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            // A file always holds one project.
            let id = value.project_ids.into_iter().next().unwrap_or(value.id);
            ChangeAnswer::Done(Changed { value: Ref { id }, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}
