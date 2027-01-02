//! The request log of an app and its visitors. `engine` saves both, see its `request_logs`.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    request_logs::{
        BROWSER, COUNTRY, DAY_MS, ERRORS, KEEP_COUNTS_DAYS, KEEP_REQUESTS, KEEP_REQUESTS_DAYS,
        LogState, PAGE, REFERRER, REQUESTS, SetRequestLogs, SetVisitorSkips, Skips, VIEWS,
        VISITORS, is_on, skips_of,
    },
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{request_logs, visitor_counts},
    sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter,
        sea_query::{Expr, ExprTrait, LikeExpr},
    },
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    list::{Order, PageQuery},
};

/// How many names each list of the visitors shows.
const MOST_NAMES: usize = 20;
const USUAL_DAYS: i64 = 30;

#[derive(Debug, Serialize, ToSchema)]
pub struct RequestLogs {
    /// Off by default
    pub on: bool,
    /// How long single requests stay
    pub keep_days: i64,
    /// How many requests stay at most. The oldest go first
    pub keep_requests: u64,
    /// How long the visitor numbers stay
    pub keep_visitors_days: i64,
    /// What the visitor numbers leave out. Empty at first
    pub skips: VisitorSkips,
}

/// Requests to these paths and from these networks count as requests, but not as views or visitors
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct VisitorSkips {
    /// Such as `/health`, or `/admin/*` for everything in there. Up to 50
    pub paths: Vec<String>,
    /// Addresses such as `203.0.113.7`. Up to 50. Podnest only knows the network of a visitor, so all of
    /// it is left out: the first three numbers of an IPv4 address, or the first three groups of an IPv6 one
    pub addresses: Vec<String>,
}

impl From<Skips> for VisitorSkips {
    fn from(skips: Skips) -> Self {
        let addresses = skips.addresses.iter().map(ToString::to_string).collect();
        Self { paths: skips.paths, addresses }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditRequestLogs {
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RequestLogsState {
    pub on: bool,
}

/// One request that a visitor sent
#[derive(Debug, Serialize, ToSchema)]
pub struct RequestEntry {
    pub id: String,
    /// The deploy that answered. Empty if none did
    pub deploy_id: Option<String>,
    pub at: i64,
    pub method: String,
    /// Without what comes after the `?`. A part that looks like a token is `*`
    pub path: String,
    pub status: i64,
    pub duration_ms: i64,
    pub bytes: i64,
    /// Two letters. Only behind Cloudflare
    pub country: Option<String>,
}

/// The numbers of one day, from midnight to midnight UTC
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct VisitorDay {
    /// When the day began
    pub at: i64,
    pub visitors: i64,
    /// Pages that a person opened
    pub views: i64,
    pub requests: i64,
    /// Answers with a status of 500 or more
    pub errors: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NameCount {
    /// `*` stands for all that were too many
    pub name: String,
    pub views: i64,
}

/// Who visited an app. The lists are by views, the most first
#[derive(Debug, Serialize, ToSchema)]
pub struct Visitors {
    /// Every day of the time, the oldest first
    pub days: Vec<VisitorDay>,
    pub pages: Vec<NameCount>,
    /// Other sites that led here
    pub referrers: Vec<NameCount>,
    pub browsers: Vec<NameCount>,
    /// Two letters each. Only behind Cloudflare
    pub countries: Vec<NameCount>,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<SetRequestLogs>(routes!(change))
        .change::<SetVisitorSkips>(routes!(change_skips))
        .read(routes!(list_requests))
        .read(routes!(read_visitors))
}

/// The app, if the caller may read its logs.
async fn readable(state: &AppState, caller: &Caller, id: &str) -> Result<()> {
    let found = Found::find_active(state.cx.db.read(), id).await?;
    caller.require("logs.read", &found.target())
}

/// Whether requests are logged, and how long they stay
#[utoipa::path(get, path = "/services/{id}/request-logs", operation_id = "read_request_logs",
    params(("id" = String, Path)), responses((status = 200, body = RequestLogs)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<RequestLogs> {
    readable(&state, &caller, &id).await?;
    Ok(Json(RequestLogs {
        on: is_on(state.cx.db.read(), &id).await?,
        keep_days: KEEP_REQUESTS_DAYS,
        keep_requests: KEEP_REQUESTS,
        keep_visitors_days: KEEP_COUNTS_DAYS,
        skips: skips_of(state.cx.db.read(), &id).await?.into(),
    }))
}

/// Switch the request log and visitor counts of an app on or off
///
/// What was saved stays until it is too old.
#[utoipa::path(put, path = "/services/{id}/request-logs", operation_id = "set_request_logs",
    params(("id" = String, Path)), request_body = EditRequestLogs,
    responses((status = 200, body = Changed<RequestLogsState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditRequestLogs>,
) -> Result<ChangeAnswer<LogState>, ApiError> {
    caller.change(&state, plan, SetRequestLogs { service_id: id, on: edit.on }).await
}

/// Choose what the visitor numbers of an app leave out
///
/// It counts from now on. What was counted before stays.
#[utoipa::path(put, path = "/services/{id}/visitor-skips", operation_id = "set_visitor_skips",
    params(("id" = String, Path)), request_body = VisitorSkips,
    responses((status = 200, body = Changed<VisitorSkips>)))]
async fn change_skips(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<VisitorSkips>,
) -> Result<ChangeAnswer<Skips>, ApiError> {
    let mut addresses = Vec::new();
    for text in edit.addresses.iter().map(|text| text.trim()).filter(|text| !text.is_empty()) {
        addresses.push(text.parse().map_err(|_| {
            let message = format!("{text} is no IP address, such as 203.0.113.7.");
            Error::invalid("addresses", message)
        })?);
    }
    let skips = Skips { paths: edit.paths, addresses };
    caller.change(&state, plan, SetVisitorSkips { service_id: id, skips }).await
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Which {
    /// The first digit of the status, such as `5` for all errors of the app
    status: Option<i64>,
    /// How the path begins
    path: Option<String>,
    /// Only requests that were answered at this time or later
    from: Option<i64>,
    /// Only requests that were answered at this time or before
    to: Option<i64>,
}

/// Requests of an app, the newest first
#[utoipa::path(get, path = "/services/{id}/requests", operation_id = "list_requests",
    params(("id" = String, Path), PageQuery, Which),
    responses((status = 200, body = Page<RequestEntry>)))]
async fn list_requests(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
    Query(which): Query<Which>,
) -> Answer<Page<RequestEntry>> {
    readable(&state, &caller, &id).await?;
    let mut rows = request_logs::Entity::find().filter(request_logs::Column::ServiceId.eq(&id));
    if let Some(digit) = which.status {
        if !(1..=5).contains(&digit) {
            return Err(Error::invalid("status", "It has to be a digit from 1 to 5.").into());
        }
        rows = rows.filter(request_logs::Column::Status.between(digit * 100, digit * 100 + 99));
    }
    if let Some(path) = which.path.filter(|path| !path.is_empty()) {
        rows = rows.filter(Expr::col(request_logs::Column::Path).like(starts_with(&path)));
    }
    if let Some(from) = which.from {
        rows = rows.filter(request_logs::Column::At.gte(from));
    }
    if let Some(to) = which.to {
        rows = rows.filter(request_logs::Column::At.lte(to));
    }
    let show = |row: request_logs::Model| {
        Some(RequestEntry {
            id: row.id,
            deploy_id: row.deploy_id,
            at: row.at,
            method: row.method,
            path: row.path,
            status: row.status,
            duration_ms: row.duration_ms,
            bytes: row.bytes,
            country: row.country,
        })
    };
    let id_of = |row: &request_logs::Model| row.id.clone();
    let (db, by) = (state.cx.db.usage(), request_logs::Column::Id);
    Ok(Json(page.read(db, rows, by, Order::NewestFirst, id_of, show).await?))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct HowLong {
    /// Up to 90, with today. 30 if it is left out
    days: Option<i64>,
}

/// How many visitors an app had, and what they looked at
///
/// Visitors are counted without cookies: the same browser in the same network counts once a day.
#[utoipa::path(get, path = "/services/{id}/visitors", operation_id = "read_visitors",
    params(("id" = String, Path), HowLong), responses((status = 200, body = Visitors)))]
async fn read_visitors(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(how_long): Query<HowLong>,
) -> Answer<Visitors> {
    readable(&state, &caller, &id).await?;
    let days = how_long.days.unwrap_or(USUAL_DAYS);
    if !(1..=KEEP_COUNTS_DAYS).contains(&days) {
        let message = format!("It has to be from 1 to {KEEP_COUNTS_DAYS}.");
        return Err(Error::invalid("days", message).into());
    }
    let today = state.cx.clock.now_ms().div_euclid(DAY_MS);
    let first = today - days + 1;
    let rows = visitor_counts::Entity::find()
        .filter(visitor_counts::Column::ServiceId.eq(&id))
        .filter(visitor_counts::Column::Day.between(first, today))
        .all(state.cx.db.usage())
        .await?;

    let mut by_day: BTreeMap<i64, VisitorDay> = (first..=today)
        .map(|day| (day, VisitorDay { at: day * DAY_MS, ..Default::default() }))
        .collect();
    let mut names: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for row in rows {
        let Some(day) = by_day.get_mut(&row.day) else { continue };
        match &*row.kind {
            VISITORS => day.visitors = row.count,
            VIEWS => day.views = row.count,
            REQUESTS => day.requests = row.count,
            ERRORS => day.errors = row.count,
            _ => *names.entry(row.kind).or_default().entry(row.name).or_default() += row.count,
        }
    }
    let mut most = |kind: &str| {
        let all = names.remove(kind).unwrap_or_default().into_iter();
        let mut all: Vec<_> = all.map(|(name, views)| NameCount { name, views }).collect();
        // The rest comes last, however much it is.
        all.sort_by_key(|entry| (entry.name == "*", -entry.views));
        all.truncate(MOST_NAMES);
        all
    };
    Ok(Json(Visitors {
        pages: most(PAGE),
        referrers: most(REFERRER),
        browsers: most(BROWSER),
        countries: most(COUNTRY),
        days: by_day.into_values().collect(),
    }))
}

/// `%` and `_` are ordinary in addresses, but not for the database.
fn starts_with(text: &str) -> LikeExpr {
    let mut pattern = text.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_");
    pattern.push('%');
    LikeExpr::new(pattern).escape('\\')
}
