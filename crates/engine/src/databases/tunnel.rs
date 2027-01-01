//! A connection from outside into a database that is closed to the internet, for work on a
//! person's own computer. `web` checks who may open one.
//!
//! engine shares no network with the databases, so a small program inside the database's own
//! container makes the connection. That also works for servers that are only reached over SSH.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use podnest_core::{Error, Result};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    io::{AsyncWriteExt, copy, split},
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;

use super::SERVICE;
use crate::{
    host::{ENVIRONMENT, Host},
    monitoring::Hosts,
};

/// Each one is a process in a database's container.
const MOST_AT_ONCE: usize = 100;
/// So that one database cannot use up all of them.
const MOST_PER_DATABASE: usize = 30;

/// `$1` is the database's address and `$2` its port. It uses the address that apps use, because
/// some databases trust everyone who comes over 127.0.0.1, even without a password.
///
/// Images made from Alpine have nc, and those made from Debian have bash. nc goes first, because
/// Alpine's cat keeps back what it reads from a connection.
///
/// The last `wait` matters: PostgreSQL is process 1 of its container, so it gets every process that
/// bash leaves behind. It takes a killed one for a crash of its own and ends all connections.
const CONNECT: &str = r#"
command -v nc >/dev/null 2>&1 && exec nc "$1" "$2"
exec bash -c '
  exec 3<>"/dev/tcp/$1/$2" 4<&0 || exit 1
  cat <&3 & cat <&4 >&3 &
  wait -n
  kill $(jobs -p) 2>/dev/null
  wait
  exit 0' /dev/tcp "$1" "$2""#;
/// Not every nc knows -z, so here bash goes first.
const TRY: &str = r#"
command -v bash >/dev/null 2>&1 && exec bash -c ': <>"/dev/tcp/$1/$2"' /dev/tcp "$1" "$2"
exec nc -z "$1" "$2""#;

#[derive(Clone)]
struct Tunnels {
    servers: Arc<dyn Hosts>,
    free: Arc<Semaphore>,
    /// By the service's ID. Only those with an open tunnel.
    per_database: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    stop: CancellationToken,
}

impl Tunnels {
    /// Room for one more tunnel, for as long as the permits are kept.
    fn permits(&self, service_id: &str) -> Option<[OwnedSemaphorePermit; 2]> {
        let mut all = self.per_database.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, free| free.available_permits() < MOST_PER_DATABASE);
        let new = || Arc::new(Semaphore::new(MOST_PER_DATABASE));
        let own = all.entry(service_id.to_owned()).or_insert_with(new).clone();
        Some([own.try_acquire_owned().ok()?, self.free.clone().try_acquire_owned().ok()?])
    }
}

#[derive(Deserialize)]
struct Wanted {
    /// The database's address, which is also the name of its container.
    name: String,
    environment_id: String,
    port: u16,
}

/// `GET /servers/{server}/databases/{service_id}/tunnel?name=&environment_id=&port=` with `Upgrade: tcp`. After the
/// answer 101, the connection carries the database's own bytes. All tunnels end with `stop`.
pub fn routes(servers: Arc<dyn Hosts>, stop: CancellationToken) -> Router {
    let free = Arc::new(Semaphore::new(MOST_AT_ONCE));
    let tunnels = Tunnels { servers, free, per_database: Arc::default(), stop };
    let path = "/servers/{server}/databases/{service_id}/tunnel";
    Router::new().route(path, get(open)).with_state(tunnels)
}

async fn open(
    State(tunnels): State<Tunnels>,
    Path((server_id, service_id)): Path<(String, String)>,
    Query(wanted): Query<Wanted>,
    mut request: Request,
) -> Response {
    let Some(upgrade) = request.extensions_mut().remove::<OnUpgrade>() else {
        return refusal(&Error::invalid("", "This address needs the header Upgrade: tcp."));
    };
    let Some(permits) = tunnels.permits(&service_id) else {
        return refusal(&Error::TooMany);
    };
    let found = async {
        let host = tunnels.servers.host(&server_id).await?;
        let container = find(&*host, &service_id, &wanted).await?;
        Ok::<_, Error>((host, container))
    };
    let (host, container) = match found.await {
        Ok(found) => found,
        Err(error) => return refusal(&error),
    };
    tokio::spawn(async move {
        let _permits = permits;
        let carry = async {
            let stream = upgrade.await.map_err(anyhow::Error::from)?;
            carry(&*host, &container, &wanted, stream).await
        };
        tokio::select! {
            () = tunnels.stop.cancelled() => {}
            result = carry => if let Err(error) = result {
                tracing::debug!("a tunnel to {} ended: {error}", wanted.name);
            }
        }
    });
    let headers = [(header::CONNECTION, "upgrade"), (header::UPGRADE, "tcp")];
    (StatusCode::SWITCHING_PROTOCOLS, headers).into_response()
}

/// The container, if it is really this database's and answers.
async fn find(host: &dyn Host, service_id: &str, wanted: &Wanted) -> Result<String> {
    let state = host.state(&wanted.name).await?;
    let state = state.ok_or_else(|| Error::conflict("This database is not running."))?;
    let has = |label: &str, value: &str| state.labels.get(label).is_some_and(|has| has == value);
    if !has(SERVICE, service_id) || !has(ENVIRONMENT, &wanted.environment_id) {
        return Err(Error::not_found("database"));
    }
    if !state.running {
        return Err(Error::conflict("This database is not running."));
    }
    if host.exec(&state.id, &command(TRY, wanted)).await?.exit_code != 0 {
        return Err(Error::conflict("This database does not answer. It may still be starting."));
    }
    Ok(state.id)
}

async fn carry(host: &dyn Host, container: &str, wanted: &Wanted, stream: Upgraded) -> Result<()> {
    let (input, mut output) = split(TokioIo::new(stream));
    let command = command(CONNECT, wanted);
    let mut answers = host.exec_stream(container, &command, Some(Box::pin(input))).await?;
    copy(&mut answers, &mut output).await?;
    Ok(output.shutdown().await?)
}

fn command(script: &str, wanted: &Wanted) -> [String; 6] {
    let port = wanted.port.to_string();
    ["sh", "-c", script, "tunnel", &wanted.name, &port].map(String::from)
}

/// The same shape as the errors of the public API.
fn refusal(error: &Error) -> Response {
    if let Error::Internal(cause) = error {
        tracing::error!("{cause:#}");
    }
    let code = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = error.public_message();
    (code, Json(json!({ "error": { "code": error.code(), "message": message, "field": null } })))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nowhere;

    #[async_trait::async_trait]
    impl Hosts for Nowhere {
        async fn host(&self, _: &str) -> Result<Arc<dyn Host>> {
            Err(Error::not_found("server"))
        }
    }

    #[test]
    fn one_database_cannot_use_up_all_tunnels() {
        let tunnels = Tunnels {
            servers: Arc::new(Nowhere),
            free: Arc::new(Semaphore::new(MOST_AT_ONCE)),
            per_database: Arc::default(),
            stop: CancellationToken::new(),
        };
        let mut first: Vec<_> = (0..30).map(|_| tunnels.permits("svc_1").unwrap()).collect();
        assert!(tunnels.permits("svc_1").is_none());
        let _second = tunnels.permits("svc_2").unwrap();
        first.pop();
        first.push(tunnels.permits("svc_1").unwrap());
        assert!(tunnels.permits("svc_1").is_none());
        drop(first);
        assert!(tunnels.permits("svc_2").is_some());
        assert_eq!(tunnels.per_database.lock().unwrap().len(), 1);
    }
}
