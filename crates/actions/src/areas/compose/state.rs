//! What each service of a project does now.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What a service of a Compose project does now
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PartState {
    Running,
    /// It has not passed its own health check yet
    Starting,
    /// It runs, but its own health check fails
    Unhealthy,
    /// It crashed and is started again
    Restarting,
    /// It ended without an error, as a task does
    Finished,
    /// It ended with an error
    Failed,
    /// It has no container, for example because the project is stopped
    Stopped,
    /// The part of Podnest that runs apps does not answer
    Unknown,
}

/// What `engine` tells `web` about one container of a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartNow {
    /// The name in the Compose file.
    pub name: String,
    pub state: PartState,
    pub exit_code: Option<i64>,
    pub restarts: u32,
}
