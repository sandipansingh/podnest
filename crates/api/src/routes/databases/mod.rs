//! What only databases have. Creating one is `POST /services` with the kind `database`.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Connection {
    pub engine: String,
    pub version: String,
    pub username: Option<String>,
    pub database_name: Option<String>,
    pub host: String,
    pub port: i64,
    pub public_host: Option<String>,
    pub public_port: Option<i64>,
    pub url_without_password: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewPassword {
    /// Empty makes a random one
    pub password: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PublicAccess {
    pub enabled: bool,
    pub port: Option<i64>,
    pub tls: Option<bool>,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::read::<Connection>("/databases/{id}/connection", "How to connect"),
        later::change::<NewPassword, Id>(
            Method::POST,
            "/databases/{id}/password",
            "Change the password",
        ),
        later::change::<PublicAccess, Id>(
            Method::POST,
            "/databases/{id}/public-access",
            "Open it to the internet, or close it",
        ),
    ])
}
