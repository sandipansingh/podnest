//! Newer versions of the image of an app, or of a one-click service.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        image_updates::{
            self as saved, ChangeImageUpdates, Mode, State as Compared, Wanted, held_back, state,
            why_not,
        },
        services::Found,
    },
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<ChangeImageUpdates>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImageUpdates {
    pub mode: Mode,
    /// From 0 to 23, read in `time_zone`. Only for `auto`.
    pub hour: Option<u32>,
    pub time_zone: Option<String>,
    /// Why Podnest cannot look for newer versions of this service.
    pub impossible: Option<String>,
    pub state: Compared,
    /// The name of the image, or of the one-click service, that `state` is about.
    pub image: Option<String>,
    /// The newest version of a one-click service.
    pub newest: Option<String>,
    /// When the registry last answered, in milliseconds.
    pub looked_at: Option<i64>,
    /// Why the last look found nothing out.
    pub problem: Option<String>,
    /// When it updates by itself, in milliseconds.
    pub update_at: Option<i64>,
    /// Why it does not update by itself right now.
    pub held_back: Option<String>,
    /// Podnest tried the newest version, and it did not stay live. It does not try it again.
    pub failed: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedImageUpdates {
    pub mode: Mode,
    /// From 0 to 23. Needed for `auto`.
    #[serde(default)]
    pub hour: Option<u32>,
    /// Such as `Asia/Kolkata`. Needed for `auto`.
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// Whether there is a newer version of a service's image
#[utoipa::path(get, path = "/services/{id}/image-updates", operation_id = "read_image_updates",
    params(("id" = String, Path)), responses((status = 200, body = ImageUpdates)))]
async fn read(
    State(app): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ImageUpdates> {
    let db = app.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let (wanted, seen) = (saved::wanted(db, &id).await?, saved::seen(db, &id).await?);
    let auto = wanted.mode == Mode::Auto;
    let held_back = if auto { held_back(db, &found.service, &seen).await? } else { None };
    let state = state(&found.service, &seen);
    Ok(Json(ImageUpdates {
        mode: wanted.mode,
        hour: wanted.hour,
        time_zone: wanted.time_zone,
        impossible: why_not(db, &found).await?.map(Into::into),
        state,
        failed: state == Compared::Newer && seen.updating.is_none() && seen.tried == seen.newest,
        image: Some(seen.image).filter(|image| !image.is_empty()),
        newest: seen.newest.filter(|version| !version.starts_with("sha256:")),
        looked_at: seen.looked_at,
        problem: seen.problem,
        update_at: seen.update_at,
        held_back: held_back.map(Into::into),
    }))
}

/// Tell the team about newer versions of an image, or also deploy them at an hour you choose
#[utoipa::path(put, path = "/services/{id}/image-updates", operation_id = "change_image_updates",
    params(("id" = String, Path)), request_body = WantedImageUpdates,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(app): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(body): Body<WantedImageUpdates>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let auto = body.mode == Mode::Auto;
    // Nothing that is not used is kept.
    let hour = body.hour.filter(|_| auto);
    let wanted = Wanted { mode: body.mode, hour, time_zone: body.time_zone.filter(|_| auto) };
    caller.change(&app, plan, ChangeImageUpdates { service_id, wanted }).await
}
