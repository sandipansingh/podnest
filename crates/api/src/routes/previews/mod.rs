//! Previews of pull requests and branches.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::{
        base_domains::Bases,
        previews::{
            ApprovePreview, Branches, ClosePreview, Copied, DataState, Details, HiddenData,
            OF_BRANCH, PreviewsState, Refused, RequestPreview, RetryPreviewData, SetPreviewData,
            SetPreviewVars, SetPreviews, VarValue, Wanted, WantedVar, all_copied, all_details,
            hidden_data, pages, preview_vars, refused,
        },
        services::{Found, free_domain},
    },
};
use podnest_core::{Error, Secret, created_at_ms};
use podnest_db::{
    entities::{deploys, previews, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use super::deploys::commits::CommitPages;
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
    /// The newest commit of the pull request or branch. Empty for an image
    pub commit_sha: String,
    /// The page of this commit at its Git host. Empty if Podnest does not know it
    #[serde(default)]
    pub commit_url: Option<String>,
    /// The tag of the image that it runs. Only for an app that runs a finished image
    pub tag: Option<String>,
    /// When it is closed if nobody asks for it again. Only for an image
    pub closes_at: Option<i64>,
    /// Nothing of this commit is built until a person approves it
    pub needs_approval: bool,
    /// Only for a preview with a database of its own
    pub data: Option<PreviewData>,
    /// Where it answers. Empty while no version of it is live
    pub url: Option<String>,
    /// All pages of a Compose project, with `url` as the first. Empty for an app
    pub pages: Vec<PreviewPage>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

/// A page of a Compose project that visitors can open
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewPage {
    /// The service in the Compose file
    pub name: String,
    pub url: String,
}

/// The copy of the database that belongs to a preview
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewData {
    /// While it is not `ready`, no version of the preview runs
    pub state: PreviewDataState,
    /// Why there is no copy
    pub reason: Option<String>,
    /// The preview's own database
    pub database_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreviewDataState {
    Waiting,
    Ready,
    Failed,
}

impl From<Copied> for PreviewData {
    fn from(Copied { state, reason, database_id, .. }: Copied) -> Self {
        let state = match state {
            DataState::Waiting => PreviewDataState::Waiting,
            DataState::Ready => PreviewDataState::Ready,
            DataState::Failed => PreviewDataState::Failed,
        };
        Self { state, reason, database_id }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewSettings {
    /// Whether each pull request gets a preview
    pub on: bool,
    pub branches: BranchPreviews,
    /// Whether a comment on each pull request says where its preview is
    pub comments: bool,
    /// Empty if previews use the env vars of the app as they are, with its real database
    pub data: Option<CopiedDatabase>,
    /// Whether a pull request gets one only if it changes something in the folders that the app
    /// watches. Without such folders it changes nothing
    pub only_touched: bool,
    /// Only pull requests with this label get one. Empty if all do
    pub label: Option<String>,
    /// Whether pull requests into other branches than the one of the app get one too
    pub any_base: bool,
    /// Pull requests that have no preview of their newest commit, the newest first. Left out in the
    /// answer to a change
    #[serde(default)]
    pub refused: Vec<RefusedPull>,
}

/// A pull request that got no preview, or no newer version of it. Its next push tries again
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct RefusedPull {
    /// Empty for a branch that a person asked for
    pub pull_request: Option<u64>,
    pub branch: Option<String>,
    /// Written by the author of the pull request, who may be a stranger
    pub title: String,
    pub reason: String,
    pub at: i64,
}

impl From<Refused> for RefusedPull {
    fn from(Refused { pull_request, branch, title, reason, at }: Refused) -> Self {
        Self { pull_request, branch, title, reason, at }
    }
}

/// Gives each new preview a copy of a database, in which names, addresses and other texts are hidden
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct CopiedDatabase {
    /// A PostgreSQL, MySQL or MariaDB database that the env vars of the app lead to
    pub database_id: String,
    /// Columns that stay as they are, as `table.column`. `*` is any text and `?` is one character
    #[serde(default)]
    pub keep: Vec<String>,
    /// Columns that are emptied although they hold only numbers or times
    #[serde(default)]
    pub hide: Vec<String>,
}

impl From<HiddenData> for CopiedDatabase {
    fn from(HiddenData { database_id, keep, hide }: HiddenData) -> Self {
        Self { database_id, keep, hide }
    }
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
    pub comments: Option<bool>,
    pub only_touched: Option<bool>,
    /// Only pull requests with this label. An empty text means all of them
    pub label: Option<String>,
    pub any_base: Option<bool>,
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

/// An env var that only the previews of an app get
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewEnvVar {
    pub name: String,
    /// Empty if it is secret. `${PODNEST_URL}` stands for the address of each preview, and
    /// `${PODNEST_PULL_REQUEST}` for the number of its pull request
    pub value: Option<String>,
    pub secret: bool,
    pub build_time: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PreviewEnvVars {
    pub items: Vec<PreviewEnvVar>,
}

/// An env var that only previews get, as it is from now on
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewPreviewEnvVar {
    pub name: String,
    /// Leave it out to keep the saved value
    #[schema(value_type = Option<String>)]
    pub value: Option<Secret>,
    /// On by default. Nobody can see the value again
    pub secret: Option<bool>,
    /// On by default. Whether the build sees it too
    pub build_time: Option<bool>,
}

/// All of them: one that is left out is removed
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewPreviewEnvVars {
    pub items: Vec<NewPreviewEnvVar>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewPreview {
    /// A branch of the app's repository. Leave it out for an image
    pub branch: Option<String>,
    /// For an app that runs a finished image: the tag to run instead of its own, such as `pr-12`.
    /// The name of the image always stays
    pub tag: Option<String>,
    /// The number of the pull request that the image was made from. Needed with a tag
    pub pull_request: Option<u64>,
    /// Only with a tag: after how many days without another call it is closed, from 1 to 90. 14 if
    /// it is left out
    pub days: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Approval {
    /// The commit you looked at. If the pull request has a newer one, this is refused
    pub commit_sha: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .change::<RequestPreview>(routes!(request))
        .read(routes!(settings))
        .change::<SetPreviews>(routes!(set))
        .read(routes!(vars))
        .change::<SetPreviewVars>(routes!(set_vars))
        .change::<SetPreviewData>(routes!(set_data))
        .change::<SetPreviewData>(routes!(stop_data))
        .change::<RetryPreviewData>(routes!(retry_data))
        .change::<ApprovePreview>(routes!(approve))
        .change::<ClosePreview>(routes!(close))
        .change::<ClosePreview>(routes!(close_pull))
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
    let mut rows = previews::Entity::find().filter(previews::Column::ServiceId.eq(&*id));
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
    let live = copies.values().filter_map(|copy| copy.live_deploy_id.as_ref());
    let live = deploys::Entity::find().filter(deploys::Column::Id.is_in(live));
    let live: HashMap<String, deploys::Model> =
        live.all(db).await?.into_iter().map(|row| (row.service_id.clone(), row)).collect();
    let mut copied = all_copied(db, copies.keys().map(|id| &**id)).await?;
    let bases = Bases::load(db).await?;
    let commits = CommitPages::load(&state.cx, &caller.access, [&*id]).await?;
    let domain = state.config.apps_domain.as_deref();
    let mut items = Vec::new();
    for row in page.items {
        let Some(details) = details.remove(&row.id) else { continue };
        let Some(copy) = copies.get(&details.copy_id) else { continue };
        let data = copied.remove(&copy.id).map(Into::into);
        let live = live.get(&copy.id).filter(|_| copy.deleted_at.is_none());
        let domain = bases.of(copy).or(free_domain(domain, &copy.server_id));
        let pages = match live.zip(domain) {
            Some((live, domain)) => pages(copy, Some(live), domain)?,
            None => Vec::new(),
        };
        let commit_url = commits.of(&id, &details.commit);
        items.push(Preview { data, commit_url, ..Preview::new(row, details, pages) });
    }
    Ok(Json(Page { items, next: page.next }))
}

impl Preview {
    /// `pages` are those of the live version.
    fn new(
        row: previews::Model,
        details: Details,
        pages: Vec<podnest_actions::areas::previews::Page>,
    ) -> Self {
        let mut pages: Vec<PreviewPage> = pages
            .into_iter()
            .map(|page| PreviewPage { name: page.name, url: format!("https://{}", page.address) })
            .collect();
        let url = pages.first().map(|page| page.url.clone());
        pages.retain(|page| !page.name.is_empty());
        Self {
            created_at: created_at_ms(&row.id).unwrap_or_default(),
            needs_approval: row.closed_at.is_none() && details.needs_approval(),
            data: None,
            url,
            pages,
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
            commit_url: None,
            tag: details.tag,
            closes_at: details.until,
            closed_at: row.closed_at,
        }
    }
}

/// Make a preview of a branch or an image, also while previews are switched off
///
/// That of a branch shows up in the list a moment later. If it cannot be made, `refused` in the
/// settings says why. It follows each push until the branch is deleted or the preview is closed.
///
/// That of an image belongs to the number of a pull request. The same call again deploys it again,
/// also if the tag is the same.
#[utoipa::path(post, path = "/services/{id}/previews", operation_id = "make_preview",
    params(("id" = String, Path)), request_body = NewPreview,
    responses((status = 200, body = Changed<Id>)))]
async fn request(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPreview>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let request = match new {
        NewPreview { tag: Some(tag), branch: None, pull_request, days } => {
            // Without a number, the action says what is missing.
            RequestPreview::of_image(id, tag, pull_request.unwrap_or_default(), days)
        }
        NewPreview { branch: Some(branch), tag: None, pull_request: None, days: None } => {
            RequestPreview::of_branch(id, branch)
        }
        _ => {
            let message = "Give a branch, or a tag with the number of a pull request.";
            return Err(Error::invalid("branch", message).into());
        }
    };
    caller.change(&state, plan, request).await
}

/// Close the preview of a pull request by its number
#[utoipa::path(delete, path = "/services/{id}/previews/pull-requests/{number}",
    operation_id = "close_preview_of_pull_request",
    params(("id" = String, Path), ("number" = i64, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn close_pull(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, number)): Path<(String, i64)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let row = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(id))
        .filter(previews::Column::PullRequest.eq(number))
        .filter(previews::Column::PullRequest.ne(OF_BRANCH))
        .filter(previews::Column::ClosedAt.is_null());
    let row = row.one(db).await?.ok_or_else(|| Error::not_found("preview"))?;
    caller.change(&state, plan, ClosePreview { id: row.id, changed_at: None }).await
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
    let Wanted { pulls: on, branches, comments, only_touched, label, any_base } =
        Wanted::read(db, &id).await?;
    let data = hidden_data(db, &id).await?.map(Into::into);
    let refused = refused(&state.cx, db, &id).await?.into_iter().map(Into::into).collect();
    let branches = branches.into();
    Ok(Json(PreviewSettings {
        on,
        branches,
        comments,
        data,
        only_touched,
        label,
        any_base,
        refused,
    }))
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
            SetPreviews {
                service_id: id,
                on: new.on,
                branches: new.branches.map(Into::into),
                comments: new.comments,
                only_touched: new.only_touched,
                label: new.label,
                any_base: new.any_base,
            },
        )
        .await
}

/// Env vars that only the previews of an app get, by name
#[utoipa::path(get, path = "/services/{id}/previews/env-vars", operation_id = "list_preview_env_vars",
    params(("id" = String, Path)), responses((status = 200, body = PreviewEnvVars)))]
async fn vars(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PreviewEnvVars> {
    let db = state.cx.db.read();
    let target = Found::find_active(db, &id).await?.place.target("env var", "");
    caller.require("env_vars.read", &Target { id: None, ..target })?;
    let items = preview_vars(&state.cx, db, &id).await?.into_iter().map(|var| PreviewEnvVar {
        name: var.name,
        value: (!var.secret).then(|| var.value.expose().to_owned()),
        secret: var.secret,
        build_time: var.build_time,
    });
    Ok(Json(PreviewEnvVars { items: items.collect() }))
}

/// Set the env vars that only the previews of an app get
///
/// They go before those of the app. An open preview gets them with the next push. Pull requests from
/// other repositories never get them.
#[utoipa::path(put, path = "/services/{id}/previews/env-vars", operation_id = "set_preview_env_vars",
    params(("id" = String, Path)), request_body = NewPreviewEnvVars,
    responses((status = 200, body = Changed<Id>)))]
async fn set_vars(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPreviewEnvVars>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let vars = new.items.into_iter().map(|var| WantedVar {
        name: var.name,
        value: var.value.map(VarValue),
        secret: var.secret.unwrap_or(true),
        build_time: var.build_time.unwrap_or(true),
    });
    caller.change(&state, plan, SetPreviewVars { service_id: id, vars: vars.collect() }).await
}

/// Give previews a copy of a database with hidden data. It counts for previews made from now on
#[utoipa::path(put, path = "/services/{id}/previews/data", operation_id = "set_preview_data",
    params(("id" = String, Path)), request_body = CopiedDatabase,
    responses((status = 200, body = Changed<Option<CopiedDatabase>>)))]
async fn set_data(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<CopiedDatabase>,
) -> Result<ChangeAnswer<Option<HiddenData>>, ApiError> {
    let CopiedDatabase { database_id, keep, hide } = new;
    let data = Some(HiddenData { database_id, keep, hide });
    caller.change(&state, plan, SetPreviewData { service_id: id, data }).await
}

/// Let new previews use the real database of the app again
#[utoipa::path(delete, path = "/services/{id}/previews/data", operation_id = "stop_preview_data",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Option<CopiedDatabase>>)))]
async fn stop_data(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Option<HiddenData>>, ApiError> {
    caller.change(&state, plan, SetPreviewData { service_id: id, data: None }).await
}

/// Try again to give a preview its copy of the database
#[utoipa::path(post, path = "/previews/{id}/data", operation_id = "retry_preview_data",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn retry_data(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RetryPreviewData { id }).await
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
