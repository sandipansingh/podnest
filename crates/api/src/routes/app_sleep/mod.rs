//! Apps that sleep while nobody visits: the setting, and the question that wakes one up.

use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_actions::areas::{
    app_sleep::{
        LEAST_MINUTES, MOST_MINUTES, SetAppSleep, SleepState, blocker, is_asleep, is_waking, of,
        wake,
    },
    services::{Found, free_domain},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{domains, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    time::{Instant, sleep},
};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    routes::auth::gate::{no_store, nothing_here, service_of, waking_up, wants_page},
};

/// A person sees the page about waking up after this. Many apps are faster, and then the person
/// sees nothing of it.
const PERSON_WAITS: Duration = Duration::from_secs(3);
/// Programs and sent forms wait longer, because they could not follow the page. Caddy waits longer
/// than this.
const PROGRAM_WAITS: Duration = Duration::from_secs(30);
const ASK_AGAIN: Duration = Duration::from_millis(300);
/// Requests that wait at once, for all apps together. Each asks the database again and again.
static ROOM: Semaphore = Semaphore::const_new(100);
/// Of these for one app, so that no app takes the room of all others.
const MOST_OF_AN_APP: u32 = 10;
/// How many wait, by service. One without any is not in it.
static WAITING: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());

/// The place of one request that waits. Free again when it is dropped, also when the visitor left.
struct Place {
    service_id: String,
    _room: SemaphorePermit<'static>,
}

impl Place {
    fn take(service_id: &str) -> Option<Self> {
        let room = ROOM.try_acquire().ok()?;
        let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        let count = waiting.entry(service_id.to_owned()).or_default();
        if *count >= MOST_OF_AN_APP {
            return None;
        }
        *count += 1;
        Some(Self { service_id: service_id.to_owned(), _room: room })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = waiting.get_mut(&self.service_id) {
            *count -= 1;
            if *count == 0 {
                waiting.remove(&self.service_id);
            }
        }
    }
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(asleep)).read(routes!(read)).change::<SetAppSleep>(routes!(change))
}

/// Wake up an app that sleeps. Caddy asks this before it passes a request on to one
///
/// Caddy keeps the request meanwhile, also what was sent with it. It asks this only after the login
/// gate and all other rules let the visitor in.
#[utoipa::path(get, path = "/gate/asleep", operation_id = "wake_app",
    responses((status = 204, description = "The app runs. Go on to it"),
        (status = 503, description = "It still wakes up"),
        (status = 404, description = "There is no app at this address")))]
async fn asleep(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let id = service_of(&state, &headers)?;
    let service = match Found::find_active(state.cx.db.read(), &id).await {
        Err(Error::NotFound { .. }) => return Ok(nothing_here()),
        found => found?.service,
    };
    let is_page = wants_page(&headers);
    let place = Place::take(&id);
    let waits = match (&place, is_page) {
        (None, _) => Duration::ZERO,
        (Some(_), true) => PERSON_WAITS,
        (Some(_), false) => PROGRAM_WAITS,
    };
    if is_awake_within(&state, &service, waits).await? {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if is_page {
        return Ok(waking_up("This app was asleep, because nobody visited it for a while."));
    }
    let text =
        "This app is waking up. It has not received this request. Send it again in a moment.\n";
    let mut answer = no_store((StatusCode::SERVICE_UNAVAILABLE, text));
    answer.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    Ok(answer)
}

/// Asks at least once, so that the app wakes up also when nobody can wait for it.
async fn is_awake_within(
    state: &AppState,
    service: &services::Model,
    time: Duration,
) -> Result<bool> {
    let until = Instant::now() + time;
    loop {
        // The job first: it ends the sleep in the database before the app runs.
        if !is_waking(state.cx.db.read(), &service.id).await? {
            if !is_asleep(state.cx.db.read(), &service.id).await? {
                return Ok(true);
            }
            wake(&state.cx, service).await?;
            state.engine.wake();
        }
        if Instant::now() + ASK_AGAIN > until {
            return Ok(false);
        }
        sleep(ASK_AGAIN).await;
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppSleep {
    /// The app sleeps after so many minutes without visitors. Empty means that it never does
    pub after_minutes: Option<u32>,
    /// Whether it sleeps right now. The next visitor wakes it up
    pub asleep: bool,
    /// Why this app cannot sleep. Also when it was switched on before the reason came
    pub cannot: Option<String>,
    pub least_minutes: u32,
    pub most_minutes: u32,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditAppSleep {
    /// Empty keeps the app awake
    pub after_minutes: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppSleepState {
    pub after_minutes: Option<u32>,
}

/// Whether an app sleeps while nobody visits it
#[utoipa::path(get, path = "/services/{id}/sleep", operation_id = "read_app_sleep",
    params(("id" = String, Path)), responses((status = 200, body = AppSleep)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<AppSleep> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let mut cannot = blocker(db, &found.service).await?;
    let free = free_domain(state.config.apps_domain.as_deref(), &found.service.server_id);
    if cannot.is_none() && free.is_none() {
        let own = domains::Entity::find()
            .filter(domains::Column::ServiceId.eq(&id))
            .filter(domains::Column::Status.eq("active"))
            .filter(domains::Column::IsOff.eq(false));
        if own.one(db).await?.is_none() {
            cannot = Some("It has no address, so no visitor could wake it up.");
        }
    }
    Ok(Json(AppSleep {
        after_minutes: of(db, &id).await?.map(|sleep| sleep.after_minutes),
        asleep: is_asleep(db, &id).await?,
        cannot: cannot.map(str::to_owned),
        least_minutes: LEAST_MINUTES,
        most_minutes: MOST_MINUTES,
    }))
}

/// Let an app sleep while nobody visits it, or keep it awake
///
/// The next visitor wakes it up. An app with several copies, open ports or scheduled jobs cannot
/// sleep.
#[utoipa::path(put, path = "/services/{id}/sleep", operation_id = "set_app_sleep",
    params(("id" = String, Path)), request_body = EditAppSleep,
    responses((status = 200, body = Changed<AppSleepState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditAppSleep>,
) -> Result<ChangeAnswer<SleepState>, ApiError> {
    let action = SetAppSleep { service_id, after_minutes: edit.after_minutes };
    caller.change(&state, plan, action).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_app_never_takes_the_room_of_all() {
        let mut places: Vec<_> = (0..MOST_OF_AN_APP).map(|_| Place::take("svc_a")).collect();
        assert!(places.iter().all(Option::is_some));
        assert!(Place::take("svc_a").is_none());
        assert!(Place::take("svc_b").is_some());
        places.pop();
        assert!(Place::take("svc_a").is_some());
        drop(places);
        assert!(WAITING.lock().unwrap().is_empty());
        assert_eq!(ROOM.available_permits(), 100);
    }
}
