//! How many earlier versions of apps stay on the servers, and making room on their disks.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        make_room::{self, KeepVersions, LastCleaning, MakeRoom, Rules, SetRules},
        services::Found,
        system,
    },
};
use podnest_db::{
    entities::servers,
    sea_orm::{EntityTrait, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<SetRules>(routes!(change))
        .change::<MakeRoom>(routes!(now))
        .read(routes!(read_kept))
        .change::<KeepVersions>(routes!(keep))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MakingRoom {
    pub rules: Rules,
    pub servers: Vec<ServerRoom>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerRoom {
    pub id: String,
    pub name: String,
    /// Podnest is making room there now
    pub working: bool,
    /// Empty if Podnest never had to
    pub last: Option<LastCleaning>,
}

/// How Podnest keeps the disks of the servers free
///
/// Only for the first team of the install.
#[utoipa::path(get, path = "/make-room", operation_id = "read_make_room",
    responses((status = 200, body = MakingRoom)))]
async fn read(State(state): State<AppState>, caller: Caller) -> Answer<MakingRoom> {
    let db = state.cx.db.read();
    caller.require("settings.read", &system::target(db).await?)?;
    let mut last = make_room::all_last(db).await?;
    let mut servers = Vec::new();
    for row in servers::Entity::find().order_by_asc(servers::Column::Id).all(db).await? {
        servers.push(ServerRoom {
            working: make_room::is_busy(db, &row.id).await?,
            last: last.remove(&row.id),
            id: row.id,
            name: row.name,
        });
    }
    Ok(Json(MakingRoom { rules: make_room::rules(db).await?, servers }))
}

/// Choose how many earlier versions stay, and when Podnest makes room by itself
///
/// `kept` is for each app that has no number of its own. A smaller number deletes the versions above
/// it after 10 minutes. The version before the live one always stays.
#[utoipa::path(put, path = "/make-room", operation_id = "set_make_room", request_body = Rules,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(rules): Body<Rules>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetRules { rules }).await
}

/// Make room on the disk of a server now
///
/// Podnest deletes the build cache and the images that failed deploys left behind. If the disk is
/// still too full, the oldest versions of the apps go too. Podnest never touches volumes, or
/// anything that it did not make.
#[utoipa::path(post, path = "/servers/{id}/make-room", operation_id = "make_room",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn now(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let answer = caller.change(&state, plan, MakeRoom { server_id }).await;
    state.engine.wake();
    answer
}

#[derive(Debug, Serialize, ToSchema)]
pub struct KeptVersions {
    /// The number for this app. Empty means that the usual one counts
    pub kept: Option<u32>,
    /// What counts for apps without a number of their own
    pub usual: u32,
}

/// How many earlier versions of an app stay on its server
#[utoipa::path(get, path = "/services/{id}/kept-versions", operation_id = "read_kept_versions",
    params(("id" = String, Path)), responses((status = 200, body = KeptVersions)))]
async fn read_kept(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<KeptVersions> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    Ok(Json(KeptVersions {
        kept: make_room::own_number(db, &id).await?,
        usual: make_room::rules(db).await?.kept,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedVersions {
    /// From 1 to 50. Empty takes the usual number
    #[serde(deserialize_with = "Option::deserialize")]
    pub kept: Option<u32>,
}

/// Choose how many earlier versions of an app stay on its server
///
/// These are the versions that you can go back to at once. A smaller number deletes the ones above
/// it after 10 minutes. The version before the live one always stays.
#[utoipa::path(put, path = "/services/{id}/kept-versions", operation_id = "keep_versions",
    params(("id" = String, Path)), request_body = WantedVersions,
    responses((status = 200, body = Changed<Id>)))]
async fn keep(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<WantedVersions>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, KeepVersions { service_id, kept: new.kept }).await
}
