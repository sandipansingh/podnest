//! The Cloudflare Tunnel of a server, for one that visitors cannot reach directly.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::tunnel::{
    self, Login, OpenWhenAway, SwitchTunnelOff, SwitchTunnelOn, TunnelState,
};
use podnest_core::{Error, Secret};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::super::settings::SettingsChanged;
use crate::engine_client::TunnelAddress;
use crate::{Answer, ApiError, AppState, Body, Caller, ChangeAnswer, PlanOnly, Query, Routes};

pub fn add_to(routes: Routes) -> Routes {
    routes
        .read(routes!(read))
        .read(routes!(addresses))
        .change::<OpenWhenAway>(routes!(change))
        .change::<SwitchTunnelOn>(routes!(switch_on))
        .change::<SwitchTunnelOff>(routes!(switch_off))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Tunnel {
    pub on: bool,
    /// `account`: Podnest makes the tunnel and its addresses. `tunnel`: you made it at Cloudflare.
    pub through: Option<String>,
    /// `off`, `connecting` or `connected`
    pub state: &'static str,
    pub problems: Vec<TunnelProblem>,
    /// Visitors may come to the server directly while the tunnel is away
    pub open_when_away: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TunnelProblem {
    /// Empty if it is about the whole tunnel
    pub host: Option<String>,
    pub message: String,
}

/// The Cloudflare Tunnel of a server
#[utoipa::path(get, path = "/servers/{id}/tunnel", operation_id = "read_tunnel",
    params(("id" = String, Path)), responses((status = 200, body = Tunnel)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Tunnel> {
    let db = state.cx.db.read();
    caller.require("servers.read", &tunnel::target(db, &id).await?)?;
    tunnel::check_server(&id)?;
    let wanted = tunnel::describe(db).await?;
    let found = tunnel::status(db).await?;
    let on = wanted["on"] == true;
    Ok(Json(Tunnel {
        on,
        through: wanted["through"].as_str().map(str::to_owned),
        state: match found.state {
            // It was just switched on, and `engine` has not started it yet.
            TunnelState::Off if on => "connecting",
            TunnelState::Off => "off",
            TunnelState::Connecting => "connecting",
            TunnelState::Connected => "connected",
        },
        problems: found
            .problems
            .into_iter()
            .map(|problem| TunnelProblem { host: problem.host, message: problem.message })
            .collect(),
        open_when_away: tunnel::opens_when_away(db).await?,
    }))
}

/// Look where your addresses lead now, before you switch the Cloudflare Tunnel on
///
/// Changes nothing. An address with a DNS record stops working when the tunnel connects, until that
/// record is removed.
#[utoipa::path(get, path = "/servers/{id}/tunnel/addresses", operation_id = "read_tunnel_addresses",
    params(("id" = String, Path)), responses((status = 200, body = Vec<TunnelAddress>)))]
async fn addresses(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Vec<TunnelAddress>> {
    let db = state.cx.db.read();
    // It makes the server ask the internet, and names domains of all teams.
    caller.require("servers.update", &tunnel::target(db, &id).await?)?;
    tunnel::check_server(&id)?;
    Ok(Json(state.engine.tunnel_addresses().await?))
}

#[derive(Deserialize, ToSchema)]
pub struct TunnelChange {
    /// Let visitors come to the server directly while the tunnel is away. Off by default, because
    /// the tunnel may be there to hide or close the server.
    pub open_when_away: bool,
}

/// Choose what happens while the Cloudflare Tunnel is away
#[utoipa::path(patch, path = "/servers/{id}/tunnel", operation_id = "change_tunnel",
    params(("id" = String, Path)), request_body = TunnelChange,
    responses((status = 200, body = SettingsChanged)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(change): Body<TunnelChange>,
) -> Result<ChangeAnswer<()>, ApiError> {
    let action = OpenWhenAway { server_id, allowed: change.open_when_away };
    caller.change(&state, plan, action).await
}

/// Give one of the two.
#[derive(Deserialize, ToSchema)]
pub struct TunnelLogin {
    /// A Cloudflare API token. Podnest then makes the tunnel and its DNS records.
    #[schema(value_type = Option<String>)]
    pub api_token: Option<Secret>,
    /// The token of a tunnel you made at Cloudflare, or the whole command shown there.
    #[schema(value_type = Option<String>)]
    pub tunnel_token: Option<Secret>,
}

/// Switch the Cloudflare Tunnel on, or change its token
#[utoipa::path(put, path = "/servers/{id}/tunnel", operation_id = "switch_tunnel_on",
    params(("id" = String, Path)), request_body = TunnelLogin,
    responses((status = 200, body = SettingsChanged)))]
async fn switch_on(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(login): Body<TunnelLogin>,
) -> Result<ChangeAnswer<()>, ApiError> {
    let login = match (login.api_token, login.tunnel_token) {
        (Some(api_token), None) => Login::Account { api_token },
        (None, Some(token)) => Login::Tunnel { token },
        _ => {
            let message = "Give either an API token or the token of a tunnel.";
            return Err(Error::invalid("api_token", message).into());
        }
    };
    caller.change(&state, plan, SwitchTunnelOn::new(server_id, login)).await
}

/// Switch the Cloudflare Tunnel off
#[utoipa::path(delete, path = "/servers/{id}/tunnel", operation_id = "switch_tunnel_off",
    params(("id" = String, Path)), responses((status = 200, body = SettingsChanged)))]
async fn switch_off(
    State(state): State<AppState>,
    caller: Caller,
    Path(server_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, SwitchTunnelOff { server_id }).await
}
