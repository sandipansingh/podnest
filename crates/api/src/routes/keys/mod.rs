//! API keys for the CLI, the MCP server and scripts.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ApiKey {
    pub id: String,
    pub team_id: String,
    pub user_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewApiKey {
    pub team_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditApiKey {
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MadeApiKey {
    pub id: String,
    /// Shown only this once
    pub token: String,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<ApiKey>("/api-keys", "API keys"),
        later::change::<NewApiKey, MadeApiKey>(Method::POST, "/api-keys", "Create an API key"),
        later::read::<ApiKey>("/api-keys/{id}", "One API key"),
        later::change::<EditApiKey, Id>(Method::PATCH, "/api-keys/{id}", "Change an API key"),
        later::act::<Id>(Method::DELETE, "/api-keys/{id}", "Delete an API key"),
    ])
}
