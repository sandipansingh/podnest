//! Where the addresses of this install lead before the tunnel is switched on. Podnest never changes
//! a DNS record that a person made, so such an address stops working with the tunnel until somebody
//! removes its record. People have to know that before.

use std::{sync::Arc, time::Duration};

use axum::{Json, Router, extract::State, response::IntoResponse, routing::get};
use futures_util::{StreamExt, stream};
use podnest_core::{Error, Result};
use serde::Serialize;
use tokio::time::{Instant, timeout_at};

use crate::{Engine, inspect::Refusal, monitoring::Hosts};

/// Nobody has this name, so its address is only there if the record is for all names.
const ANY: &str = "podnest-check";
const AT_ONCE: usize = 10;
/// Somebody waits for the answer, and each of them asks the DNS.
const MOST: usize = 100;
/// For all of them together. `web` waits a little longer.
const LONGEST: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Address {
    /// Such as `shop.example.com` or `*.apps.example.com`.
    pub host: String,
    /// The IP addresses that its DNS record leads to now. Empty if it has none.
    pub leads_to: Vec<String>,
    /// The DNS answered.
    pub known: bool,
}

pub fn routes(servers: Arc<dyn Hosts>) -> Router {
    Router::new().route("/tunnel/addresses", get(answer)).with_state(servers)
}

async fn answer(State(servers): State<Arc<dyn Hosts>>) -> Result<impl IntoResponse, Refusal> {
    let starting = || Error::conflict("Podnest is still starting. Try again in a moment.");
    Ok(Json(find(&*servers.engine().ok_or_else(starting)?).await?))
}

/// Every address that visitors would reach only through the tunnel.
pub async fn find(engine: &Engine) -> Result<Vec<Address>> {
    let end = Instant::now() + LONGEST;
    let look = async |host: String| {
        let name = match host.strip_prefix("*.") {
            Some(parent) => format!("{ANY}.{parent}"),
            None => host.clone(),
        };
        let found = timeout_at(end, engine.outside.dns.addresses(&name)).await;
        let found = found.ok().and_then(Result::ok);
        let known = found.is_some();
        let leads_to = found.unwrap_or_default().iter().map(ToString::to_string).collect();
        Address { host, leads_to, known }
    };
    let hosts = engine.tunnel.all_hosts(&engine.cx).await?;
    Ok(stream::iter(hosts.into_iter().take(MOST)).map(look).buffered(AT_ONCE).collect().await)
}
