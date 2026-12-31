//! Older logs of a service: the switch, and the search. `engine` saves the lines.

mod search;

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

use axum::{
    Json,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    ActorKind,
    areas::{
        deploys::{KEEP_FREE, hidden_of_service},
        old_logs::{
            ClearOldLogs, Keep, KeepState, MOST_BYTES, MOST_DAYS, SavedLine, SetOldLogs, folder_of,
            of, segments,
        },
        services::Found,
    },
};
use podnest_core::{Error, OrInternal, Result, Stream};
use podnest_db::{
    entities::deploys,
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect},
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{OwnedMutexGuard, Semaphore},
    task::spawn_blocking,
    time::timeout,
};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use self::search::{Budget, Filter, Found as Lines, Place, check_text, clears, search};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    answer,
};

const MOST_LINES: usize = 200;
/// Searches of all teams that run at the same time. Each takes one processor for a few seconds.
static ROOM: Semaphore = Semaphore::const_new(2);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

type Turns = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
static TURNS: LazyLock<Turns> = LazyLock::new(Mutex::default);

/// One search at a time for each person or key, and for each team.
async fn turn(id: String) -> OwnedMutexGuard<()> {
    let own = {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        turns.entry(id).or_default().clone()
    };
    own.lock_owned().await
}

/// Whether the log of a service is kept, and what is saved
#[derive(Debug, Serialize, ToSchema)]
pub struct OldLogs {
    /// Off by default
    pub on: bool,
    /// How many days lines stay
    pub days: i64,
    pub most_days: i64,
    /// What is saved now
    pub bytes: u64,
    /// What it can be at most. The oldest lines go first
    pub most_bytes: u64,
    /// Too little is free on the server's disk, so nothing more is saved until there is room
    pub disk_full: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditOldLogs {
    pub on: bool,
    /// From 1 to 30
    pub days: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OldLogsState {
    pub on: bool,
    pub days: i64,
}

/// One line that a service wrote to its log
#[derive(Debug, Serialize, ToSchema)]
pub struct OldLogLine {
    pub at_ms: i64,
    /// The name of the app, or of the service in the Compose file
    pub source: String,
    pub stream: Stream,
    pub text: String,
    /// The deploy that wrote it. A database has none
    pub deploy_id: Option<String>,
    /// The number of that deploy
    pub deploy_number: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OldLogPage {
    /// The newest first
    pub items: Vec<OldLogLine>,
    /// Pass it as `after` to go on. It can be there with few items or none, because one search
    /// looks at a limited number of lines. Empty when everything was searched
    pub next: Option<String>,
    /// How far back this search looked
    pub searched_to: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<SetOldLogs>(routes!(change))
        .change::<ClearOldLogs>(routes!(clear))
        .read(routes!(list))
}

/// The service, if the caller may read its log. The same rules as for the live log.
async fn readable(state: &AppState, caller: &Caller, id: &str) -> Result<Found> {
    let found = Found::find_active(state.cx.db.read(), id).await?;
    let target = found.target();
    caller.require("logs.read", &target)?;
    if found.service.kind == ServiceKind::Database {
        caller.require("databases.update", &target)?;
    }
    Ok(found)
}

/// Whether the log of a service is kept
#[utoipa::path(get, path = "/services/{id}/old-logs", operation_id = "read_old_logs",
    params(("id" = String, Path)), responses((status = 200, body = OldLogs)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<OldLogs> {
    readable(&state, &caller, &id).await?;
    let keep = of(state.cx.db.read(), &id).await?.unwrap_or_default();
    let data_dir = state.config.data_dir.clone();
    let look = move || -> Result<(u64, bool)> {
        let folder = folder_of(&data_dir, &id);
        let there = clears(&folder)? >= keep.clears;
        let files = if there { segments(&folder)? } else { Vec::new() };
        let bytes = files.iter().map(|file| file.bytes).sum();
        let disk = rustix::fs::statvfs(&data_dir).internal()?;
        Ok((bytes, disk.f_bavail * disk.f_frsize < KEEP_FREE))
    };
    let (bytes, disk_full) = spawn_blocking(look).await.internal()??;
    Ok(Json(OldLogs {
        on: keep.on,
        days: keep.days,
        most_days: MOST_DAYS,
        bytes,
        most_bytes: MOST_BYTES,
        disk_full,
    }))
}

/// Keep the log of a service for some days, or stop it
///
/// Lines are saved on Podnest's own server, without the values of secrets. After switching it off,
/// saved lines stay until they are too old.
#[utoipa::path(put, path = "/services/{id}/old-logs", operation_id = "set_old_logs",
    params(("id" = String, Path)), request_body = EditOldLogs,
    responses((status = 200, body = Changed<OldLogsState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditOldLogs>,
) -> Result<ChangeAnswer<KeepState>, ApiError> {
    let action = SetOldLogs { service_id, on: edit.on, days: edit.days };
    caller.change(&state, plan, action).await
}

/// Delete all saved lines of a service
///
/// This cannot be undone. New lines are still saved if it is on.
#[utoipa::path(delete, path = "/services/{id}/old-logs", operation_id = "clear_old_logs",
    params(("id" = String, Path)), responses((status = 200, body = Changed<OldLogsState>)))]
async fn clear(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<KeepState>, ApiError> {
    caller.change(&state, plan, ClearOldLogs { service_id }).await
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Which {
    /// A text in the line. Capital letters do not matter
    search: Option<String>,
    /// `err` for the error output only, `out` for the rest
    stream: Option<Stream>,
    /// The name of one service in the Compose file
    source: Option<String>,
    /// Only what this version wrote
    deploy_id: Option<String>,
    /// Lines from this time on, in milliseconds
    from: Option<i64>,
    /// Lines up to this time, in milliseconds
    to: Option<i64>,
    /// How many at most, up to 200, which is also the default
    limit: Option<usize>,
    /// The `next` of the page before
    after: Option<String>,
}

/// Search the older logs of a service, the newest lines first
///
/// A database writes data of failed queries to its log, so that one needs `databases.update` as
/// well, and an AI cannot read it.
#[utoipa::path(get, path = "/services/{id}/old-logs/lines", operation_id = "list_old_log_lines",
    params(("id" = String, Path), Which), responses((status = 200, body = OldLogPage)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(which): Query<Which>,
) -> Result<Response, ApiError> {
    let found = readable(&state, &caller, &id).await?;
    if found.service.kind == ServiceKind::Database && caller.actor.kind == ActorKind::Mcp {
        let message = "An AI cannot read the log of a database, because it can hold its data.";
        return Ok(answer::error(403, "forbidden", message, None));
    }
    let before = match &which.after {
        None => Place::NEWEST,
        Some(after) => Place::read(after)
            .ok_or_else(|| Error::invalid("after", "It has to be the \"next\" of a page."))?,
    };
    let keep: Keep = of(state.cx.db.read(), &id).await?.unwrap_or_default();
    let filter = Filter {
        text: check_text(which.search.as_deref().unwrap_or_default())?,
        stream: which.stream,
        source: which.source,
        deploy_id: which.deploy_id,
        from: which.from.unwrap_or_default().max(keep.oldest(state.cx.clock.now_ms())),
        to: which.to,
    };
    let limit = which.limit.unwrap_or(MOST_LINES).clamp(1, MOST_LINES);
    let wait = async {
        // First the own ones, so that nobody fills the places that all teams share.
        let person = turn(caller.actor.id.clone()).await;
        let team = turn(found.place.project.team_id.clone()).await;
        (person, team, ROOM.acquire().await)
    };
    let room = timeout(LONGEST_WAIT, wait).await.map_err(|_| {
        Error::conflict("Other searches are running. Please try again in a moment.")
    })?;
    let folder = folder_of(&state.config.data_dir, &id);
    // Without them, no line may be shown.
    let hidden = hidden_of_service(&state.cx, &id).await?;
    let work = spawn_blocking(move || {
        // It ends by itself soon, also when nobody waits for it any more.
        let _room = room;
        if clears(&folder)? < keep.clears {
            return Ok(Lines { lines: Vec::new(), next: None, searched_to: None });
        }
        search(&folder, &filter, &hidden, before, limit, Budget::NORMAL)
    });
    let found = work.await.internal()??;
    let numbers = numbers(&state, &id, &found.lines).await?;
    let show = |line: SavedLine| OldLogLine {
        deploy_number: line.deploy_id.as_ref().and_then(|id| numbers.get(id).copied()),
        at_ms: line.at_ms,
        source: line.source,
        stream: line.stream,
        text: line.text,
        deploy_id: line.deploy_id,
    };
    let page = OldLogPage {
        items: found.lines.into_iter().map(show).collect(),
        next: found.next.map(|place| place.to_string()),
        searched_to: found.searched_to,
    };
    Ok(Json(page).into_response())
}

/// The numbers of the deploys that wrote these lines.
async fn numbers(
    state: &AppState,
    service_id: &str,
    lines: &[SavedLine],
) -> Result<HashMap<String, i64>> {
    let ids: BTreeSet<&String> = lines.iter().filter_map(|line| line.deploy_id.as_ref()).collect();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let rows = deploys::Entity::find()
        .select_only()
        .columns([deploys::Column::Id, deploys::Column::Number])
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::Id.is_in(ids))
        .into_tuple::<(String, i64)>();
    Ok(rows.all(state.cx.db.read()).await?.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_team_waits_for_itself_and_not_for_others() {
        let soon = Duration::from_millis(20);
        let first = turn("team_a_test".into()).await;
        assert!(timeout(soon, turn("team_a_test".into())).await.is_err());
        assert!(timeout(soon, turn("team_b_test".into())).await.is_ok());
        drop(first);
        assert!(timeout(soon, turn("team_a_test".into())).await.is_ok());
    }
}
