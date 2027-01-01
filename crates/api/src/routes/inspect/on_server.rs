//! A terminal on a server itself, for the owner of the install.

use axum::{
    Json,
    extract::{Path, State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use podnest_actions::areas::inspect::on_server::{
    self, OpenServerTerminal, SetServerTerminal, TerminalState,
};
use podnest_core::Error;
use podnest_db::sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use super::{
    engine,
    terminal::{Place, Rights, is_own_page, other_page, refuse, sized, start},
};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query,
    routes::auth::password::Fresh,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerTerminal {
    /// Off by default
    pub on: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditServerTerminal {
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerTerminalState {
    pub on: bool,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Size {
    /// 80 by default
    columns: Option<u16>,
    /// 24 by default
    rows: Option<u16>,
}

async fn require(caller: &Caller, db: &impl ConnectionTrait, id: &str) -> Result<(), ApiError> {
    for (permission, target) in on_server::all_needs(db, id).await? {
        caller.require(&permission, &target)?;
    }
    Ok(())
}

/// Whether a server's own terminal is switched on
#[utoipa::path(get, path = "/servers/{id}/terminal-access", operation_id = "read_server_terminal",
    params(("id" = String, Path)), responses((status = 200, body = ServerTerminal)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ServerTerminal> {
    let db = state.cx.db.read();
    require(&caller, db, &id).await?;
    Ok(Json(ServerTerminal { on: on_server::is_on(db, &id).await? }))
}

/// Switch a server's own terminal on or off
///
/// Only for the owner of the install, who signed in a moment ago. Off also ends the open ones.
#[utoipa::path(put, path = "/servers/{id}/terminal-access", operation_id = "set_server_terminal",
    params(("id" = String, Path)), request_body = EditServerTerminal,
    responses((status = 200, body = Changed<ServerTerminalState>)))]
pub async fn set(
    State(state): State<AppState>,
    caller: Caller,
    fresh: Result<Fresh, Response>,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditServerTerminal>,
) -> Result<ChangeAnswer<TerminalState>, Response> {
    // First, so that people of another team only learn that there is no such server.
    let allowed = require(&caller, state.cx.db.read(), &server_id).await;
    allowed.map_err(IntoResponse::into_response)?;
    fresh?;
    let change = SetServerTerminal { server_id, on: edit.on };
    caller.change(&state, plan, change).await.map_err(IntoResponse::into_response)
}

/// A terminal on a server itself, as a WebSocket
///
/// Only for the owner of the install, in the dashboard, and only where it is switched on. It works
/// like the terminal of a service. If the last sign-in is over 10 minutes old, it says
/// `{"error": "...", "code": "sign_in_again"}`.
#[utoipa::path(get, path = "/servers/{id}/terminal", operation_id = "open_server_terminal",
    params(("id" = String, Path), Size),
    responses((status = 101, description = "Connected")))]
pub async fn open(
    State(state): State<AppState>,
    caller: Caller,
    fresh: Result<Fresh, Response>,
    Path(id): Path<String>,
    Query(size): Query<Size>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    require(&caller, state.cx.db.read(), &id).await?;
    caller.person()?;
    if !is_own_page(&headers) {
        return Ok(other_page());
    }
    let upgrade = upgrade.map_err(|_| Error::invalid("", "This address needs a WebSocket."))?;
    if fresh.is_err() {
        let why = json!({
            "error": "Please sign in again first, to show that it is you.",
            "code": "sign_in_again",
        });
        return Ok(upgrade.on_upgrade(async move |socket| refuse(socket, why).await));
    }
    let (columns, rows) = (sized(size.columns, 80).to_string(), sized(size.rows, 24).to_string());
    let size = [("columns", &*columns), ("rows", &*rows)];
    let address = engine::address(&id, "server-terminal", &size)?;
    podnest_actions::run(&state.cx, &caller.actor, OpenServerTerminal { server_id: id.clone() })
        .await?;
    Ok(start(upgrade, Rights { state, caller, place: Place::Server(id) }, address, None))
}
