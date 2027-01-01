//! How safe a server is, and making it safer. Only for the Owner of the first team.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::server_safety::{
        self, ChangeServerSafety, ImageReport, LookAtServer, PERMISSION, Report, ScanImages,
        SetDailyLook, Step,
    },
};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::settings::SettingsChanged;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<LookAtServer>(routes!(look))
        .change::<ChangeServerSafety>(routes!(change))
        .change::<SetDailyLook>(routes!(set_daily_look))
        .read(routes!(read_images))
        .change::<ScanImages>(routes!(scan_images))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerSafety {
    /// What the last look found. Empty if nobody looked yet.
    pub report: Option<Report>,
    /// A look or a change was ordered and has not ended.
    pub working: bool,
    /// Why the last look or change failed, for people.
    pub problem: Option<String>,
    /// Whether Podnest looks every day, and tells when security updates or a restart wait.
    pub daily_look: bool,
}

/// Whether a job of a group is due or runs, and if not, why the last one failed.
async fn jobs_of(state: &AppState, group: String) -> Result<(bool, Option<String>), ApiError> {
    let db = state.cx.db.read();
    let mine = || jobs::Entity::find().filter(jobs::Column::GroupKey.eq(&group));
    let now = state.cx.clock.now_ms();
    // One for later only looks whether a change took itself back.
    let working = mine()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .filter(jobs::Column::RunAt.lte(now))
        .one(db)
        .await?
        .is_some();
    let last = mine()
        .filter(jobs::Column::State.is_in([JobState::Done, JobState::Failed]))
        .order_by_desc(jobs::Column::FinishedAt)
        .order_by_desc(jobs::Column::Id)
        .one(db)
        .await?;
    let failed = last.filter(|job| !working && job.state == JobState::Failed);
    Ok((working, failed.and_then(|job| job.error)))
}

/// How safe a server is
#[utoipa::path(get, path = "/servers/{id}/safety", operation_id = "read_server_safety",
    params(("id" = String, Path)), responses((status = 200, body = ServerSafety)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ServerSafety> {
    let db = state.cx.db.read();
    caller.require(PERMISSION, &server_safety::target(db, &id).await?)?;
    let (working, problem) = jobs_of(&state, server_safety::group(&id)).await?;
    let daily_look = server_safety::daily(db, &id).await?.is_some();
    let report = server_safety::read(db, &id).await?;
    Ok(Json(ServerSafety { report, working, problem, daily_look }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SafetyLook {
    /// Also asks which new versions of programs there are.
    #[serde(default)]
    pub refresh: bool,
}

/// Look at a server again. It changes nothing there
#[utoipa::path(post, path = "/servers/{id}/safety/look", operation_id = "look_at_server_safety",
    params(("id" = String, Path)), request_body = SafetyLook,
    responses((status = 200, body = SettingsChanged)))]
async fn look(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(look): Body<SafetyLook>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, LookAtServer { server_id, refresh: look.refresh }).await
}

/// Change the firewall, SSH, Fail2ban or updates. A new firewall and SSH without passwords take
/// themselves back after 10 minutes unless they are kept
#[utoipa::path(post, path = "/servers/{id}/safety/changes", operation_id = "change_server_safety",
    params(("id" = String, Path)), request_body = Step,
    responses((status = 200, body = SettingsChanged)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(step): Body<Step>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, ChangeServerSafety { server_id, step }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct DailyLook {
    pub on: bool,
}

/// Look at a server every day, and send a message when security updates have waited for 3 days or
/// when it needs a restart. It installs nothing
#[utoipa::path(put, path = "/servers/{id}/safety/daily-look",
    operation_id = "set_daily_server_look", params(("id" = String, Path)),
    request_body = DailyLook, responses((status = 200, body = Changed<Id>)))]
async fn set_daily_look(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(DailyLook { on }): Body<DailyLook>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetDailyLook { server_id, on }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImageScan {
    /// What the last scan found. Empty if there was none.
    pub report: Option<ImageReport>,
    /// A scan was ordered and has not ended.
    pub working: bool,
    /// Why the last scan failed, for people.
    pub problem: Option<String>,
}

/// Known holes in the images of the apps on a server
#[utoipa::path(get, path = "/servers/{id}/safety/images", operation_id = "read_image_scan",
    params(("id" = String, Path)), responses((status = 200, body = ImageScan)))]
async fn read_images(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ImageScan> {
    let db = state.cx.db.read();
    caller.require(PERMISSION, &server_safety::target(db, &id).await?)?;
    let (working, problem) = jobs_of(&state, server_safety::image_group(&id)).await?;
    let report = server_safety::read_images(db, &id).await?;
    Ok(Json(ImageScan { report, working, problem }))
}

/// Look for known holes in the images of the apps on a server
#[utoipa::path(post, path = "/servers/{id}/safety/images/scan", operation_id = "scan_images",
    params(("id" = String, Path)), responses((status = 200, body = SettingsChanged)))]
async fn scan_images(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, ScanImages { server_id }).await
}
