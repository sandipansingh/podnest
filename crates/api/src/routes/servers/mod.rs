//! Servers, and what runs on them.

mod tunnel;

use axum::http::Method;
use podnest_db::kinds::ServerKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Server {
    pub id: String,
    /// Empty means every team can use it
    pub team_id: Option<String>,
    pub name: String,
    pub kind: ServerKind,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub roles: Vec<String>,
    pub builds_at_once: i64,
    pub status: String,
    pub last_seen_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewServer {
    pub team_id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: Option<i64>,
    pub username: Option<String>,
    /// Empty makes a new key pair
    pub private_key: Option<String>,
    pub roles: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditServer {
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub roles: Option<Vec<String>>,
    pub builds_at_once: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewCloudServer {
    pub connection_id: String,
    pub name: String,
    pub region: String,
    pub size: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ServerUsage {
    pub at: i64,
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    pub net_in: i64,
    pub net_out: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub running: bool,
    pub service_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Image {
    pub id: String,
    pub name: String,
    pub size_bytes: i64,
    pub in_use: bool,
}

pub fn routes() -> Routes {
    tunnel::add_to(Routes::new())
        .planned(later::crud::<Server, NewServer, EditServer>("/servers", "servers"))
        .planned([
            later::act::<Id>(Method::POST, "/servers/{id}/check", "Check that it can be used"),
            later::change::<NewCloudServer, Id>(
                Method::POST,
                "/servers/create-in-cloud",
                "Rent a new server and add it",
            ),
            later::list::<ServerUsage>("/servers/{id}/usage", "Memory, CPU and disk over time"),
            later::list::<Container>("/servers/{id}/containers", "Containers on it"),
            later::list::<Image>("/servers/{id}/images", "Images on it"),
            later::read::<serde_json::Value>(
                "/servers/{id}/terminal",
                "A terminal, as a WebSocket",
            ),
        ])
}
