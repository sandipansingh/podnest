//! Previews of pull requests.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Preview {
    pub id: String,
    pub service_id: String,
    pub environment_id: String,
    pub pull_request: i64,
    pub branch: String,
    pub url: Option<String>,
    pub closed_at: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<Preview>("/services/{id}/previews", "Previews of a service"),
        later::act::<Id>(Method::POST, "/previews/{id}/close", "Close a preview"),
    ])
}
