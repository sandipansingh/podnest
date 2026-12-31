//! Looking into what runs: containers, images, the files in volumes, and a terminal.
//!
//! `web` decides who may ask. `engine` still checks each time, by the labels in Docker, that a
//! container or volume belongs to the service it is asked for.

mod containers;
mod files;
mod helper;
mod jobs;
mod raw;
mod terminal;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use bollard::{Docker, errors::Error as DockerError};
use podnest_core::Error;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::monitoring::Hosts;

pub use containers::{ContainerInfo, ImageInfo, VolumeInfo};
pub use files::{Entry, Files};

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

/// Each open folder or file is a small container for a moment.
const MOST_HELPERS: usize = 8;

#[derive(Clone)]
struct Inspect {
    servers: Arc<dyn Hosts>,
    helpers: Arc<Semaphore>,
    terminals: terminal::Terminals,
    stop: CancellationToken,
}

/// What `web` can ask for. Everything ends with `stop`.
pub fn routes(servers: Arc<dyn Hosts>, stop: CancellationToken) -> Router {
    Router::new()
        .route("/inspect/{server}/containers", get(containers::containers))
        .route("/inspect/{server}/images", get(containers::images))
        .route("/inspect/{server}/volumes", get(containers::volumes))
        .route("/inspect/{server}/files", get(files::list))
        .route("/inspect/{server}/files/content", get(files::read))
        .route("/inspect/{server}/terminal", get(terminal::open))
        .with_state(Inspect {
            servers,
            helpers: Arc::new(Semaphore::new(MOST_HELPERS)),
            terminals: Default::default(),
            stop,
        })
}

/// An error on its way to `web`, in the same shape as those of the public API.
struct Refusal(Error);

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
