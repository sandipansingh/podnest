//! What a new app of a team gets if nobody says how much it may use.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::teams::app_defaults::{AppDefaults, SetAppDefaults},
};
use podnest_core::Error;
use podnest_db::{
    entities::teams,
    sea_orm::{EntityTrait, QueryFilter},
};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn add(routes: Routes) -> Routes {
    routes.read(routes!(read_app_defaults)).change::<SetAppDefaults>(routes!(set_app_defaults))
}

/// What new apps of a team get
///
/// Everyone in the team may read it, because their new apps get it.
#[utoipa::path(get, path = "/teams/{id}/app-defaults", operation_id = "read_app_defaults",
    params(("id" = String, Path)), responses((status = 200, body = AppDefaults)))]
async fn read_app_defaults(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<AppDefaults> {
    let db = state.cx.db.read();
    let team = teams::Entity::find_by_id(id).filter(super::visible(&state, &caller).await?);
    let team = team.one(db).await?.ok_or_else(|| Error::not_found("team"))?;
    Ok(Json(AppDefaults::of(db, &team.id).await?))
}

/// Choose what new apps of a team get. Apps that are there already stay as they are
#[utoipa::path(put, path = "/teams/{id}/app-defaults", operation_id = "set_app_defaults",
    params(("id" = String, Path)), request_body = AppDefaults,
    responses((status = 200, body = Changed<Id>)))]
async fn set_app_defaults(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(defaults): Body<AppDefaults>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetAppDefaults { team_id: id, defaults }).await
}
