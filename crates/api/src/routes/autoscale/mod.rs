//! How many copies of an app run now, if that follows how busy it is.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{autoscale, services::Found};
use podnest_db::{entities::deploys, sea_orm::EntityTrait};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Routes};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CopiesNow {
    /// How many copies of the live version Podnest wants to run now. Empty without a live version
    pub copies: Option<u16>,
    /// Why there are not more, although the app is busy
    pub problem: Option<String>,
}

/// How many copies of an app run now
#[utoipa::path(get, path = "/services/{id}/copies-now", operation_id = "read_copies_now",
    params(("id" = String, Path)), responses((status = 200, body = CopiesNow)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<CopiesNow> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let live = match &found.service.live_deploy_id {
        Some(live) => {
            deploys::Entity::find_by_id(live).one(db).await.map_err(podnest_core::Error::from)?
        }
        None => None,
    };
    let Some(live) = live else { return Ok(Json(CopiesNow { copies: None, problem: None })) };
    let copies = autoscale::copies_now(db, &id, &live.settings.0).await?;
    let problem = autoscale::choice(db, &id).await?.and_then(|choice| choice.problem);
    Ok(Json(CopiesNow { copies: Some(copies), problem }))
}
