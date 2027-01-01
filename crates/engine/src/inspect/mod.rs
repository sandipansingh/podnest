//! Looking into what runs: containers, images, the files in volumes, and a terminal.
//!
//! `web` decides who may ask. `engine` still checks each time, by the labels in Docker, that a
//! container or volume belongs to the service it is asked for.

mod containers;
mod files;
mod helper;
mod jobs;
mod on_server;
mod raw;
mod terminal;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use bollard::{Docker, errors::Error as DockerError};
use podnest_core::Error;
use podnest_db::Db;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::monitoring::Hosts;

pub use containers::{ContainerInfo, ImageInfo};
pub use files::{Entry, Files};
pub(crate) use on_server::OwnShell;
pub use on_server::{ServerShell, end_lost_shells};

/// Docker itself, on one server. Keep the `Host` that gave it, which holds the way there open.
#[derive(Clone)]
pub struct Inside {
    /// For short questions.
    pub(crate) docker: Docker,
    /// For what takes long or sends a lot, so that it does not hold up anything else.
    pub(crate) streams: Docker,
    /// Leads to the same Docker as `streams`.
    pub(crate) socket: PathBuf,
}

/// Each open folder is a small container for a moment.
const MOST_HELPERS: usize = 8;
/// A download keeps its container for as long as the other side takes.
const MOST_DOWNLOADS: usize = 16;
const MOST_DOWNLOADS_PER_ENVIRONMENT: usize = 3;
/// The same for a file on its way into a volume.
const MOST_UPLOADS: usize = 8;
const MOST_UPLOADS_PER_ENVIRONMENT: usize = 2;
/// Each one is a shell in the container of an app and takes its memory.
const MOST_TERMINALS: usize = 100;
const MOST_TERMINALS_PER_SERVICE: usize = 10;

/// Room for a number of things at once, of which one service or environment gets only a part.
#[derive(Clone)]
pub(crate) struct Room {
    free: Arc<Semaphore>,
    /// Only those that have something open.
    owners: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    each: usize,
}

impl Room {
    pub(crate) fn new(all: usize, each: usize) -> Self {
        Self { free: Arc::new(Semaphore::new(all)), owners: Arc::default(), each }
    }

    /// Room for one more, for as long as the permits are kept.
    pub(crate) fn take(&self, owner: &str) -> Result<[OwnedSemaphorePermit; 2], Error> {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners.retain(|_, free| free.available_permits() < self.each);
        let new = || Arc::new(Semaphore::new(self.each));
        let own = owners.entry(owner.to_owned()).or_insert_with(new).clone();
        let full = |_| Error::TooMany;
        let own = own.try_acquire_owned().map_err(full)?;
        Ok([own, self.free.clone().try_acquire_owned().map_err(full)?])
    }
}

#[derive(Clone)]
struct Inspect {
    servers: Arc<dyn Hosts>,
    helpers: Arc<Semaphore>,
    downloads: Room,
    uploads: Room,
    terminals: Room,
    /// Empty until the database opens.
    database: Arc<OnceLock<Db>>,
    /// The open terminals, each with its clean-up.
    open: TaskTracker,
    stop: CancellationToken,
}

/// What `web` can ask for. Everything ends with `stop`. Wait for `open` after that, or shells stay.
pub fn routes(
    servers: Arc<dyn Hosts>,
    database: Arc<OnceLock<Db>>,
    open: TaskTracker,
    stop: CancellationToken,
) -> Router {
    Router::new()
        .route("/inspect/{server}/containers", get(containers::containers))
        .route("/inspect/{server}/images", get(containers::images))
        .route("/inspect/{server}/files", get(files::list))
        .route("/inspect/{server}/files/content", get(files::read).put(files::upload))
        .route("/inspect/{server}/terminal", get(terminal::open))
        .route("/inspect/{server}/server-terminal", get(on_server::open))
        .with_state(Inspect {
            servers,
            helpers: Arc::new(Semaphore::new(MOST_HELPERS)),
            downloads: Room::new(MOST_DOWNLOADS, MOST_DOWNLOADS_PER_ENVIRONMENT),
            uploads: Room::new(MOST_UPLOADS, MOST_UPLOADS_PER_ENVIRONMENT),
            terminals: Room::new(MOST_TERMINALS, MOST_TERMINALS_PER_SERVICE),
            database,
            open,
            stop,
        })
}

/// An error on its way to `web`, in the same shape as those of the public API.
pub(crate) struct Refusal(Error);

impl<E: Into<Error>> From<E> for Refusal {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        if let Error::Internal(cause) = &self.0 {
            tracing::error!("{cause:#}");
        }
        let code = StatusCode::from_u16(self.0.status());
        let field = if let Error::Invalid { field, .. } = &self.0 { Some(field) } else { None };
        let (name, message) = (self.0.code(), self.0.public_message());
        let body = json!({ "error": { "code": name, "message": message, "field": field } });
        (code.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(body)).into_response()
    }
}

fn docker_error(error: DockerError) -> Error {
    anyhow::Error::new(error).context("Docker").into()
}

fn is_missing(error: &DockerError) -> bool {
    matches!(error, DockerError::DockerResponseServerError { status_code: 404, .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_service_cannot_take_all_the_room() {
        let room = Room::new(100, 10);
        let all: Vec<_> = (0..10).map(|_| room.take("svc_1").unwrap()).collect();
        assert!(room.take("svc_1").is_err());
        assert!(room.take("svc_2").is_ok());
        drop(all);
        assert!(room.take("svc_1").is_ok());
    }
}
