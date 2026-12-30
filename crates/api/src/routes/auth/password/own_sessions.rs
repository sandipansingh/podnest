//! The places where a person is signed in.

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::request::Parts,
    response::{IntoResponse, Response},
};
use podnest_actions::areas::password::{EndSession, SessionRef};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::sessions,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::SESSION_MS;
use crate::{
    Answer, ApiError, AppState, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

const MINUTE_MS: i64 = 60 * 1000;
/// How long after signing in a person may change how they sign in.
const FRESH_MS: i64 = 10 * MINUTE_MS;
/// `last_seen_at` is not more exact than this, to save writes.
const SEEN_EVERY_MS: i64 = 5 * MINUTE_MS;

pub(super) fn routes() -> Routes {
    Routes::new().read(routes!(list)).change::<EndSession>(routes!(end))
}

/// A caller who signed in a moment ago. Take it instead of [`Caller`] where a change decides how
/// the person signs in, so that a session left open or stolen is not enough. Anyone else gets 403
/// with the code `sign_in_again`.
pub struct Fresh(pub Caller);

impl FromRequestParts<AppState> for Fresh {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let caller = <Caller as FromRequestParts<AppState>>::from_request_parts(parts, state).await;
        let caller = caller.map_err(IntoResponse::into_response)?;
        caller.person().map_err(|error| ApiError(error).into_response())?;
        let id = caller.session_id.as_deref().unwrap_or_default();
        let session = sessions::Entity::find_by_id(id).one(state.cx.db.read()).await;
        let session = session.map_err(|error| ApiError(error.into()).into_response())?;
        let started = session.map(|session| session.expires_at - SESSION_MS).unwrap_or_default();
        if started + FRESH_MS <= state.cx.clock.now_ms() {
            let message = "Please sign in again first, to show that it is you.";
            return Err(crate::answer::error(403, "sign_in_again", message, None));
        }
        Ok(Self(caller))
    }
}

/// Remembers that the session was used. Called by `GET /me`, which the dashboard asks first.
pub(super) async fn seen(state: &AppState, caller: &Caller) -> Result<()> {
    let Some(id) = &caller.session_id else { return Ok(()) };
    let now = state.cx.clock.now_ms();
    let old = sessions::Entity::find_by_id(id)
        .filter(sessions::Column::LastSeenAt.lte(now - SEEN_EVERY_MS))
        .one(state.cx.db.read())
        .await?;
    if old.is_some() {
        let tx = state.cx.db.begin_write().await?;
        sessions::Entity::update_many()
            .col_expr(sessions::Column::LastSeenAt, Expr::value(now))
            .filter(sessions::Column::Id.eq(id.as_str()))
            .exec(&*tx)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Session {
    pub id: String,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub last_seen_at: i64,
    /// The one you are using now.
    pub current: bool,
}

/// Where you are signed in
#[utoipa::path(get, path = "/me/sessions", operation_id = "list_my_sessions", params(PageQuery),
    responses((status = 200, body = Page<Session>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Session>> {
    let rows = sessions::Entity::find()
        .filter(sessions::Column::UserId.eq(caller.person()?))
        .filter(sessions::Column::ExpiresAt.gt(state.cx.clock.now_ms()));
    let show = |session: sessions::Model| {
        Some(Session {
            current: caller.session_id.as_ref() == Some(&session.id),
            id: session.id,
            ip: session.ip,
            user_agent: session.user_agent,
            last_seen_at: session.last_seen_at,
        })
    };
    let db = state.cx.db.read();
    let id_of = |session: &sessions::Model| session.id.clone();
    let page = page.read(db, rows, sessions::Column::Id, Order::NewestFirst, id_of, show).await?;
    Ok(Json(page))
}

/// Sign out somewhere else
#[utoipa::path(delete, path = "/me/sessions/{id}", operation_id = "end_my_session",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn end(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<SessionRef>, ApiError> {
    let user_id = caller.person().map_err(Error::from)?.to_owned();
    caller.change(&state, plan, EndSession { user_id, id }).await
}
