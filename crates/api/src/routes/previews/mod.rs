//! Previews of pull requests and branches.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        previews::{
            ApprovePreview, Branches, ClosePreview, Details, OF_BRANCH, PreviewsState, SetPreviews,
            Wanted, all_details,
        },
        services::{Found, Reach},
    },
};
use podnest_core::created_at_ms;
use podnest_db::{
    entities::{previews, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Preview {
    pub id: String,
    /// The app that the preview is of
    pub service_id: String,
    pub environment_id: String,
    /// The copy of the app, with its deploys and logs
    pub copy_id: String,
    /// Empty for the preview of a branch
    pub pull_request: Option<i64>,
    pub branch: String,
    /// Written by the author of the pull request, who may be a stranger. For a branch, the message
    /// of its newest commit, if the Git host told it
    pub title: String,
    pub author: Option<String>,
    /// The repository with the change
    pub from_repo: Option<String>,
    /// Whether the change comes from another repository
    pub from_fork: bool,
    /// The newest commit of the pull request or branch
    pub commit_sha: String,
    /// Nothing of this commit is built until a person approves it
    pub needs_approval: bool,
    /// Where it answers. Empty while no version of it is live
    pub url: Option<String>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewSettings {
    /// Whether each pull request gets a preview
    pub on: bool,
    pub branches: BranchPreviews,
}

/// Previews of branches that have no pull request with a preview
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BranchPreviews {
    /// Whether the next push to a branch gives it a preview
    pub on: bool,
    /// Only branches that fit one of these, in which `*` is any text and `?` is one character.
    /// Without one, every branch except the app's own. Always say them, so that nothing empties
    /// the list by accident
    pub names: Vec<String>,
    /// How many may be open at once, from 1 to 10
    pub most: usize,
}

/// What is left out stays as it is
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ChangePreviewSettings {
    pub on: Option<bool>,
    pub branches: Option<BranchPreviews>,
}

impl From<Branches> for BranchPreviews {
    fn from(Branches { on, names, most }: Branches) -> Self {
        Self { on, names, most }
    }
}

impl From<BranchPreviews> for Branches {
    fn from(BranchPreviews { on, names, most }: BranchPreviews) -> Self {
        Self { on, names, most }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Approval {
    /// The commit you looked at. If the pull request has a newer one, this is refused
    pub commit_sha: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(settings))
        .change::<SetPreviews>(routes!(set))
        .change::<ApprovePreview>(routes!(approve))
        .change::<ClosePreview>(routes!(close))
}

/// Only the ones that are open, or only the closed ones.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct WhichPreviews {
    open: Option<bool>,
}

/// The previews of an app, newest first
#[utoipa::path(get, path = "/services/{id}/previews", operation_id = "list_previews",
    params(("id" = String, Path), PageQuery, WhichPreviews), responses((status = 200, body = Page<Preview>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
    Query(which): Query<WhichPreviews>,
) -> Answer<Page<Preview>> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let mut rows = previews::Entity::find().filter(previews::Column::ServiceId.eq(id));
    if let Some(open) = which.open {
        let closed_at = previews::Column::ClosedAt;
        rows = rows.filter(if open { closed_at.is_null() } else { closed_at.is_not_null() });
    }
    let id_of = |row: &previews::Model| row.id.clone();
    let page = page.read(db, rows, previews::Column::Id, Order::NewestFirst, id_of, Some).await?;
    let mut details = all_details(db, page.items.iter().map(|row| &*row.id)).await?;
    let copies = details.values().map(|one| &one.copy_id);
    let copies = services::Entity::find().filter(services::Column::Id.is_in(copies));
    let copies: HashMap<String, services::Model> =
        copies.all(db).await?.into_iter().map(|copy| (copy.id.clone(), copy)).collect();
    let domain = state.config.apps_domain.as_deref();
    let items = page.items.into_iter().filter_map(|row| {
        let details = details.remove(&row.id)?;
        let copy = copies.get(&details.copy_id)?;
        Some(Preview::new(row, details, copy, domain))
    });
    Ok(Json(Page { items: items.collect(), next: page.next }))
}

impl Preview {
    fn new(
        row: previews::Model,
        details: Details,
        copy: &services::Model,
        domain: Option<&str>,
    ) -> Self {
        let live = copy.live_deploy_id.is_some()
            && copy.deleted_at.is_none()
            && Reach::of(copy) == Reach::Public;
        Self {
            created_at: created_at_ms(&row.id).unwrap_or_default(),
            needs_approval: row.closed_at.is_none() && details.needs_approval(),
            url: domain.filter(|_| live).map(|domain| format!("https://{}.{domain}", copy.slug)),
            id: row.id,
            service_id: row.service_id,
            environment_id: row.environment_id,
            copy_id: details.copy_id,
            pull_request: (row.pull_request != OF_BRANCH).then_some(row.pull_request),
            branch: row.branch,
            title: details.title,
            author: details.author,
            from_repo: details.from_repo,
            from_fork: details.from_fork,
            commit_sha: details.commit,
            closed_at: row.closed_at,
        }
    }
}

/// What of an app gets previews
#[utoipa::path(get, path = "/services/{id}/previews/settings", operation_id = "read_preview_settings",
    params(("id" = String, Path)), responses((status = 200, body = PreviewSettings)))]
async fn settings(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PreviewSettings> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let Wanted { pulls, branches } = Wanted::read(db, &id).await?;
    Ok(Json(PreviewSettings { on: pulls, branches: branches.into() }))
}

/// Change what of an app gets previews. Open ones that no longer fit are removed
#[utoipa::path(patch, path = "/services/{id}/previews/settings", operation_id = "change_preview_settings",
    params(("id" = String, Path)), request_body = ChangePreviewSettings,
    responses((status = 200, body = Changed<PreviewSettings>)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<ChangePreviewSettings>,
) -> Result<ChangeAnswer<PreviewsState>, ApiError> {
    caller
        .change(
            &state,
            plan,
            SetPreviews { service_id: id, on: new.on, branches: new.branches.map(Into::into) },
        )
        .await
}

/// Build a commit from another repository
#[utoipa::path(post, path = "/previews/{id}/approve", operation_id = "approve_preview",
    params(("id" = String, Path)), request_body = Approval,
    responses((status = 200, body = Changed<Id>)))]
async fn approve(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<Approval>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let actor_id = Some(caller.actor.id.clone());
    let action = ApprovePreview { id, commit_sha: new.commit_sha, actor_id };
    caller.change(&state, plan, action).await
}

/// Close a preview. The next push to the pull request or branch makes it again
#[utoipa::path(post, path = "/previews/{id}/close", operation_id = "close_preview",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn close(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ClosePreview { id, changed_at: None }).await
}
