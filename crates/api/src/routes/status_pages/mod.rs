//! Status pages of a team. What visitors see is in `public`.

mod badge;
mod public;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::status_pages::{
        self, ChangeStatusPage, CreateStatusPage, DeleteStatusNote, DeleteStatusPage, NoteKind,
        ShownApp, WriteStatusNote, target,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::settings,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .change::<CreateStatusPage>(routes!(create))
        .read(routes!(read))
        .change::<ChangeStatusPage>(routes!(change))
        .change::<DeleteStatusPage>(routes!(delete))
        .change::<WriteStatusNote>(routes!(write_note))
        .change::<WriteStatusNote>(routes!(change_note))
        .change::<DeleteStatusNote>(routes!(delete_note))
        .read(routes!(public::read))
        .read(routes!(badge::badge))
}

/// A page that everyone on the internet can open while it is on
#[derive(Debug, Serialize, ToSchema)]
pub struct StatusPage {
    /// Also the end of its address: `/status/<id>`
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub about: String,
    /// While it is off, visitors get the same answer as for an address that does not exist
    pub on: bool,
    /// In the order of the page
    pub apps: Vec<StatusApp>,
    /// The newest first
    pub notes: Vec<StatusNote>,
    /// Whether Podnest checks the apps at all, which the setting `monitoring.enabled` decides.
    /// Without it, the page says "not measured"
    pub monitoring: bool,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct StatusApp {
    pub service_id: String,
    /// What visitors read
    pub name: String,
}

/// `problem` and `work` count until they are over. `info` says nothing about the state
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StatusNoteKind {
    Problem,
    Work,
    Info,
}

impl From<NoteKind> for StatusNoteKind {
    fn from(kind: NoteKind) -> Self {
        match kind {
            NoteKind::Problem => Self::Problem,
            NoteKind::Work => Self::Work,
            NoteKind::Info => Self::Info,
        }
    }
}

impl From<StatusNoteKind> for NoteKind {
    fn from(kind: StatusNoteKind) -> Self {
        match kind {
            StatusNoteKind::Problem => Self::Problem,
            StatusNoteKind::Work => Self::Work,
            StatusNoteKind::Info => Self::Info,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StatusNote {
    pub id: String,
    pub kind: StatusNoteKind,
    pub title: String,
    pub text: String,
    pub at: i64,
    /// Empty while the problem or the work goes on
    pub over_at: Option<i64>,
}

fn shown(id: String, page: status_pages::StatusPage, monitoring: bool) -> StatusPage {
    let app = |app: ShownApp| StatusApp { service_id: app.service_id, name: app.name };
    let note = |note: status_pages::Note| StatusNote {
        id: note.id,
        kind: note.kind.into(),
        title: note.title,
        text: note.text,
        at: note.at,
        over_at: note.over_at,
    };
    StatusPage {
        id,
        team_id: page.team_id,
        name: page.name,
        about: page.about,
        on: page.on,
        apps: page.apps.into_iter().map(app).collect(),
        notes: page.notes.into_iter().map(note).collect(),
        monitoring,
    }
}

async fn monitoring(db: &impl ConnectionTrait) -> Result<bool> {
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("monitoring.enabled"))
        .one(db)
        .await?;
    Ok(setting.and_then(|setting| setting.value).is_some_and(|value| value.0 == true))
}

/// Status pages of your teams
///
/// All of them at once, because a team can only have a few.
#[utoipa::path(get, path = "/status-pages", operation_id = "list_status_pages",
    responses((status = 200, body = Page<StatusPage>)))]
async fn list(State(state): State<AppState>, caller: Caller) -> Answer<Page<StatusPage>> {
    let db = state.cx.db.read();
    let monitoring = monitoring(db).await?;
    let pages = status_pages::of_teams(db, &caller.access.team_ids()).await?;
    let items = pages
        .into_iter()
        .filter(|(id, page)| caller.access.allows("services.read", &target(&page.team_id, id)))
        .map(|(id, page)| shown(id, page, monitoring))
        .collect();
    Ok(Json(Page { items, next: None }))
}

/// One status page
#[utoipa::path(get, path = "/status-pages/{id}", operation_id = "read_status_page",
    params(("id" = String, Path)), responses((status = 200, body = StatusPage)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<StatusPage> {
    let db = state.cx.db.read();
    let page = status_pages::read(db, &id).await?;
    let page = page.ok_or_else(|| Error::not_found("status page"))?;
    caller.require("services.read", &target(&page.team_id, &id))?;
    Ok(Json(shown(id, page, monitoring(db).await?)))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewStatusPage {
    pub team_id: String,
    /// What visitors read on top. The address is made from it and does not change later
    pub name: String,
}

/// Create a status page
///
/// It is off and empty at first.
#[utoipa::path(post, path = "/status-pages", operation_id = "create_status_page",
    request_body = NewStatusPage, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewStatusPage>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateStatusPage::new(new.team_id, new.name)?).await
}

/// What is missing stays as it is
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditStatusPage {
    pub name: Option<String>,
    pub about: Option<String>,
    /// Whether everyone on the internet can open it
    pub on: Option<bool>,
    /// All of them, in the order of the page
    pub apps: Option<Vec<StatusApp>>,
}

/// Change a status page, or switch it on or off
#[utoipa::path(patch, path = "/status-pages/{id}", operation_id = "change_status_page",
    params(("id" = String, Path)), request_body = EditStatusPage,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditStatusPage>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let app = |app: StatusApp| ShownApp { service_id: app.service_id, name: app.name };
    let apps = edit.apps.map(|apps| apps.into_iter().map(app).collect());
    let change = ChangeStatusPage { id, name: edit.name, about: edit.about, on: edit.on, apps };
    caller.change(&state, plan, change).await
}

/// Delete a status page with its notes
#[utoipa::path(delete, path = "/status-pages/{id}", operation_id = "delete_status_page",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteStatusPage { id }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewStatusNote {
    pub kind: StatusNoteKind,
    /// One line
    pub title: String,
    /// Visitors see it as it is, never as HTML
    #[serde(default)]
    pub text: String,
}

/// Write a note for visitors
#[utoipa::path(post, path = "/status-pages/{id}/notes", operation_id = "write_status_note",
    params(("id" = String, Path)), request_body = NewStatusNote,
    responses((status = 200, body = Changed<Id>)))]
async fn write_note(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewStatusNote>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let note = WriteStatusNote::new(id, new.kind.into(), new.title, new.text);
    caller.change(&state, plan, note).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditStatusNote {
    pub kind: StatusNoteKind,
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// Whether the problem or the work is over
    pub over: bool,
}

/// Change a note, or say that it is over
#[utoipa::path(put, path = "/status-pages/{id}/notes/{note}", operation_id = "change_status_note",
    params(("id" = String, Path), ("note" = String, Path)), request_body = EditStatusNote,
    responses((status = 200, body = Changed<Id>)))]
async fn change_note(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, note)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditStatusNote>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let kind = edit.kind.into();
    let change = WriteStatusNote::change(id, note, kind, edit.title, edit.text, edit.over);
    caller.change(&state, plan, change).await
}

/// Delete a note
#[utoipa::path(delete, path = "/status-pages/{id}/notes/{note}",
    operation_id = "delete_status_note", params(("id" = String, Path), ("note" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn delete_note(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, note)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteStatusNote { page_id: id, note_id: note }).await
}
