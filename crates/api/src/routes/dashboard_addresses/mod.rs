//! Who may open the dashboard, by IP address.

use std::{convert::Infallible, net::IpAddr};

use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::request::Parts,
};
use podnest_actions::areas::{
    dashboard_addresses::{self, SetDashboardAddresses},
    system,
};
use podnest_core::Error;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, PlanOnly, Query, Routes, guard,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetDashboardAddresses>(routes!(set))
}

/// Where the request comes from. `None` if this cannot be told.
struct From(Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for From {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        // Docker passes on whoever comes by IPv6 with the address of the network's gateway, which
        // the web server never lets in. `web` is in the same network.
        let routes = tokio::fs::read_to_string("/proc/net/route").await.unwrap_or_default();
        let is_known = |ip: &IpAddr| !ip.is_unspecified() && !gateways(&routes).contains(ip);
        Ok(Self(Some(guard::address(parts).to_canonical()).filter(is_known)))
    }
}

/// From Linux's own list. Each line has the network's name, where to, and the gateway, the last two
/// as the hexadecimal digits of the number in the memory of the computer.
fn gateways(routes: &str) -> Vec<IpAddr> {
    let gateway = |line: &str| {
        let gateway = u32::from_str_radix(line.split_whitespace().nth(2)?, 16).ok()?;
        (gateway != 0).then(|| IpAddr::from(gateway.to_ne_bytes()))
    };
    routes.lines().skip(1).filter_map(gateway).collect()
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DashboardAddresses {
    /// The IP addresses and ranges that can open the dashboard. Empty means everyone
    pub allow: Vec<String>,
    /// Yours now. Empty if Podnest cannot see it, for example because you come by IPv6
    pub yours: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewDashboardAddresses {
    /// Such as `203.0.113.7`, or `203.0.113.0/24` for a range. Your own has to be among them. An
    /// empty list lets everyone in
    pub allow: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DashboardAddressesChanged {
    pub audit_event_id: String,
}

/// Who can open the dashboard, by IP address
#[utoipa::path(get, path = "/system/dashboard-addresses", operation_id = "read_dashboard_addresses",
    responses((status = 200, body = DashboardAddresses)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    From(yours): From,
) -> Answer<DashboardAddresses> {
    let db = state.cx.db.read();
    caller.require("*", &system::target(db).await?)?;
    let allow = dashboard_addresses::read(db).await?;
    Ok(Json(DashboardAddresses { allow, yours: yours.map(|ip| ip.to_string()) }))
}

/// Let only some IP addresses open the dashboard
///
/// The API, API keys and AI tools then work only from there too. Webhooks, deploy hooks, public
/// status pages and the login gate of apps stay open for everyone.
#[utoipa::path(put, path = "/system/dashboard-addresses", operation_id = "set_dashboard_addresses",
    request_body = NewDashboardAddresses,
    responses((status = 200, body = DashboardAddressesChanged)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    From(from): From,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDashboardAddresses>,
) -> Result<ChangeAnswer<()>, ApiError> {
    if from.is_none() && !new.allow.is_empty() {
        let message = "Podnest cannot see your own address, so it cannot tell whether you would lock \
                       yourself out. This is so if you come by IPv6. Open the dashboard by IPv4 first.";
        return Err(Error::conflict(message).into());
    }
    caller.change(&state, plan, SetDashboardAddresses { allow: new.allow, from }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_is_read_from_linux() {
        let routes = "Iface\tDestination\tGateway \tFlags\neth0\t00000000\t010012AC\t0003\n\
                      eth0\t000012AC\t00000000\t0001\n";
        let gateway: IpAddr = "172.18.0.1".parse().unwrap();
        if cfg!(target_endian = "little") {
            assert_eq!(gateways(routes), [gateway]);
        }
        assert!(gateways("").is_empty());
    }
}
