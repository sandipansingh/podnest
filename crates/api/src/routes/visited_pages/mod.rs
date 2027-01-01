//! The setting that opens the most visited pages of an app before a new version goes live.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    request_logs,
    services::Found,
    visited_pages::{DAYS, LEAST_VIEWS, SetVisitedPages, VisitedPages, blocker, most_visited, of},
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
    Routes::new().read(routes!(read)).change::<SetVisitedPages>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PageCheck {
    /// Off by default
    pub on: bool,
    /// Pages that are never opened, with everything below them
    pub skip: Vec<String>,
    /// Why it does nothing for this app. Also when it was switched on before the reason came
    pub cannot: Option<String>,
    /// Without the request log, Podnest does not know which pages people visit
    pub request_logs: bool,
    /// What the next deploy would open, the most visited first. Empty for somebody who may not read
    /// the visitors of this app
    pub pages: Option<Vec<VisitedPage>>,
    /// A page needs so many views to be opened
    pub least_views: i64,
    /// In so many days
    pub days: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VisitedPage {
    pub path: String,
    pub views: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditPageCheck {
    pub on: bool,
    /// Such as `/account`. Everything below is left out too. The pages stay as they are if this is
    /// left out
    pub skip: Option<Vec<String>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PageCheckState {
    pub on: bool,
    pub skip: Vec<String>,
}

/// Whether the most visited pages are opened before a new version goes live, and which ones
#[utoipa::path(get, path = "/services/{id}/visited-pages", operation_id = "read_visited_pages",
    params(("id" = String, Path)), responses((status = 200, body = PageCheck)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<PageCheck> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::not_found("app").into());
    }
    let VisitedPages { on, skip } = of(db, &id).await?;
    let pages = match caller.require("logs.read", &found.target()) {
        Err(_) => None,
        Ok(()) => {
            let now_ms = state.cx.clock.now_ms();
            let pages = most_visited(&state.cx.db, &id, &skip, now_ms).await?.into_iter();
            Some(pages.map(|page| VisitedPage { path: page.path, views: page.views }).collect())
        }
    };
    Ok(Json(PageCheck {
        on,
        skip,
        cannot: blocker(&found.service).map(str::to_owned),
        request_logs: request_logs::is_on(db, &id).await?,
        pages,
        least_views: LEAST_VIEWS,
        days: DAYS,
    }))
}

/// Open the most visited pages before a new version of an app goes live, or stop that
///
/// Podnest opens up to 20 pages in the live and in the new version. If one works in the live version
/// and is gone or fails in the new one, the new version does not go live. Both use the same data, so
/// name pages that change something when they are opened.
#[utoipa::path(put, path = "/services/{id}/visited-pages", operation_id = "set_visited_pages",
    params(("id" = String, Path)), request_body = EditPageCheck,
    responses((status = 200, body = Changed<PageCheckState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditPageCheck>,
) -> Result<ChangeAnswer<VisitedPages>, ApiError> {
    let skip = match edit.skip {
        Some(skip) => skip,
        None => of(state.cx.db.read(), &service_id).await?.skip,
    };
    caller.change(&state, plan, SetVisitedPages { service_id, on: edit.on, skip }).await
}
