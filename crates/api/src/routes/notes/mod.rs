//! What people write down about an app: a short note, and a picture of its own.

use axum::{
    Json,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Ref,
    areas::{
        notes::{SetIcon, SetNote, icon_of, icon_versions, note_of},
        services::Found,
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::services,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, Places, PlanOnly, Query,
    Routes, later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read_note))
        .change::<SetNote>(routes!(set_note))
        .read(routes!(list_icons))
        .read(routes!(read_icon))
        .change::<SetIcon>(routes!(set_icon))
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AppNote {
    /// Plain text with at most 2,000 characters, never HTML. Everybody who may see the app can read
    /// it. Empty means that there is none
    pub text: Option<String>,
}

/// The note on an app
#[utoipa::path(get, path = "/services/{id}/note", operation_id = "read_app_note",
    params(("id" = String, Path)), responses((status = 200, body = AppNote)))]
async fn read_note(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<AppNote> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    Ok(Json(AppNote { text: note_of(db, &id).await? }))
}

/// Write the note on an app, or take it away
///
/// Do not write a password into it: everybody who may see the app can read it.
#[utoipa::path(put, path = "/services/{id}/note", operation_id = "set_app_note",
    params(("id" = String, Path)), request_body = AppNote,
    responses((status = 200, body = Changed<Id>)))]
async fn set_note(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(note): Body<AppNote>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetNote { service_id, text: note.text }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppIcons {
    pub items: Vec<AppIcon>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AppIcon {
    pub service_id: String,
    /// Where the picture is. It changes with the picture
    pub address: String,
}

/// The apps you can see that have an icon of their own
#[utoipa::path(get, path = "/icons", operation_id = "list_app_icons",
    responses((status = 200, body = AppIcons)))]
async fn list_icons(State(state): State<AppState>, caller: Caller) -> Answer<AppIcons> {
    let db = state.cx.db.read();
    let versions = icon_versions(db).await?;
    if versions.is_empty() {
        return Ok(Json(AppIcons { items: Vec::new() }));
    }
    let places = Places::load(db, &caller.access).await?;
    let seen: Vec<String> = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::Id.in_subquery(Places::services(places.with(
            &caller.access,
            "services.read",
            "service",
        ))))
        .order_by_asc(services::Column::Id)
        .into_tuple()
        .all(db)
        .await?;
    let one = |service_id: String| {
        let version = versions.get(&service_id)?;
        let address = format!("{BASE}/services/{service_id}/icon?v={version}");
        Some(AppIcon { service_id, address })
    };
    Ok(Json(AppIcons { items: seen.into_iter().filter_map(one).collect() }))
}

/// The icon of an app
#[utoipa::path(get, path = "/services/{id}/icon", operation_id = "read_app_icon",
    params(("id" = String, Path)),
    responses((status = 200, description = "A PNG or WebP picture", body = Vec<u8>,
        content_type = "image/*")))]
async fn read_icon(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let icon = icon_of(db, &id).await?.ok_or_else(|| Error::not_found("icon"))?;
    let headers = [
        ("content-type", icon.kind),
        // The browser must not guess another kind, nor run anything if the file is opened by itself.
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'none'; sandbox"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cache-control", "private, max-age=3600"),
    ];
    Ok((headers, icon.bytes).into_response())
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditAppIcon {
    /// A PNG or WebP up to 100 KB and 512 pixels, as `data:image/png;base64,…`. Empty takes the icon
    /// away
    pub picture: Option<String>,
}

/// Give an app an icon of its own, or take it away
#[utoipa::path(put, path = "/services/{id}/icon", operation_id = "set_app_icon",
    params(("id" = String, Path)), request_body = EditAppIcon,
    responses((status = 200, body = Changed<Id>)))]
async fn set_icon(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditAppIcon>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetIcon { service_id, picture: edit.picture }).await
}
