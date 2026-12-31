//! A team's own templates. They are installed like those in Podnest's list.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::templates::{
        self, ChangeTeamTemplate, CreateTeamTemplate, DeleteTeamTemplate, OpenTeamTemplate,
        TeamTemplateContent,
    },
};
use podnest_core::Result;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    later::Id,
};

/// Seeing one takes the same as seeing all services of its team.
const READ: &str = "services.read";

#[derive(Serialize, ToSchema)]
pub struct TeamTemplate {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub description: String,
    /// Goes up with every change
    pub version: String,
    pub changed_at: i64,
}

#[derive(Serialize, ToSchema)]
pub struct TeamTemplateDetails {
    #[serde(flatten)]
    pub about: TeamTemplate,
    pub content: TeamTemplateContent,
}

impl From<templates::TeamTemplate> for TeamTemplate {
    fn from(from: templates::TeamTemplate) -> Self {
        let templates::Summary { name, description, version, changed_at } = from.summary;
        Self {
            id: from.id,
            team_id: from.team_id,
            name,
            description,
            version: version.to_string(),
            changed_at,
        }
    }
}

/// One that the caller may see. For everyone else it does not exist.
pub async fn open(state: &AppState, caller: &Caller, id: &str) -> Result<OpenTeamTemplate> {
    let db = state.cx.db.read();
    let found = templates::find(db, id).await?;
    caller.require(READ, &templates::target(&found.team_id, &found.id))?;
    templates::read(db, found).await
}

/// Templates that your teams made
///
/// Install one with its ID at `POST /templates/{slug}/install`. The list has no further pages.
#[utoipa::path(get, path = "/team-templates", operation_id = "list_team_templates",
    responses((status = 200, body = Page<TeamTemplate>)))]
pub async fn list(State(state): State<AppState>, caller: Caller) -> Answer<Page<TeamTemplate>> {
    let mut all = templates::list(state.cx.db.read(), &caller.access.team_ids()).await?;
    all.retain(|one| caller.access.allows(READ, &templates::target(&one.team_id, &one.id)));
    Ok(Json(Page { items: all.into_iter().map(Into::into).collect(), next: None }))
}

/// One template of a team, as it was written
#[utoipa::path(get, path = "/team-templates/{id}", operation_id = "read_team_template",
    params(("id" = String, Path)), responses((status = 200, body = TeamTemplateDetails)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<TeamTemplateDetails> {
    let OpenTeamTemplate { about, content } = open(&state, &caller, &id).await?;
    Ok(Json(TeamTemplateDetails { about: about.into(), content }))
}

#[derive(Deserialize, ToSchema)]
pub struct NewTeamTemplate {
    pub team_id: String,
    /// The Compose project it is made from. It is refused if one of the project's secret values
    /// stands in it
    pub from_service_id: Option<String>,
    pub content: TeamTemplateContent,
}

/// Save a Compose file as a template of your team
///
/// It never holds a password, key or token: one that is found in it is refused.
#[utoipa::path(post, path = "/team-templates", operation_id = "create_team_template",
    request_body = NewTeamTemplate, responses((status = 200, body = Changed<Id>)))]
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewTeamTemplate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = CreateTeamTemplate::new(new.team_id, new.content);
    action.from_service_id = new.from_service_id;
    caller.change(&state, plan, action).await
}

/// Replace what a template of your team holds
///
/// Services that were installed from it stay as they are until someone updates them.
#[utoipa::path(put, path = "/team-templates/{id}", operation_id = "change_team_template",
    params(("id" = String, Path)), request_body = TeamTemplateContent,
    responses((status = 200, body = Changed<Id>)))]
pub async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(content): Body<TeamTemplateContent>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeTeamTemplate { id, content }).await
}

/// Delete a template of your team
///
/// Services that were installed from it keep running, but get no more updates.
#[utoipa::path(delete, path = "/team-templates/{id}", operation_id = "delete_team_template",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteTeamTemplate { id }).await
}
