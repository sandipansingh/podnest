//! Deploys, their logs, and going back to an earlier one.

use axum::http::Method;
use podnest_core::LogLine;
use podnest_db::kinds::{DeployState, DeployTrigger};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Deploy {
    pub id: String,
    pub service_id: String,
    pub number: i64,
    pub state: DeployState,
    /// Whether visitors see this one
    pub live: bool,
    /// Whether its container runs
    pub awake: bool,
    /// Why it failed
    pub reason: Option<String>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub branch: Option<String>,
    pub trigger: DeployTrigger,
    pub url: Option<String>,
    pub actor_id: Option<String>,
    pub started_at: Option<i64>,
    pub ready_at: Option<i64>,
    pub live_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeploy {
    /// Empty means the newest one of the branch
    pub commit_sha: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Resume {
    /// Publish the newest ready deploy now, or wait for the next push
    pub publish_newest: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Rollback {
    pub with_database: Option<bool>,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<Deploy>("/deploys", "Deploys, newest first"),
        later::read::<Deploy>("/deploys/{id}", "One deploy"),
        later::live::<LogLine>("/deploys/{id}/logs", "The build log as it is written"),
        later::change::<NewDeploy, Id>(Method::POST, "/services/{id}/deploys", "Deploy"),
        later::act::<Id>(Method::POST, "/deploys/{id}/cancel", "Stop a deploy"),
        later::change::<Rollback, Id>(
            Method::POST,
            "/deploys/{id}/rollback",
            "Go back to this deploy",
        ),
        later::change::<Resume, Id>(
            Method::POST,
            "/services/{id}/resume",
            "Let new pushes go live again after a rollback",
        ),
        later::act::<Id>(Method::POST, "/services/{id}/upload", "Deploy files from a computer"),
    ])
}
