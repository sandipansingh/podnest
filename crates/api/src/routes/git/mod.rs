//! Connections to Git hosts, DNS providers, registries and others, and what each one needs.

use podnest_db::kinds::ConnectionKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{Routes, later};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Connection {
    pub id: String,
    pub team_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub name: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewConnection {
    pub team_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub name: String,
    /// The fields that `GET /providers` names
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditConnection {
    pub name: Option<String>,
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Repo {
    pub name: String,
    pub url: String,
    pub default_branch: Option<String>,
    pub private: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Branch {
    pub name: String,
    pub commit_sha: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Provider {
    /// Such as `dns` or `notifications`
    pub kind: String,
    pub id: String,
    pub name: String,
    /// Not tried with a real account yet
    pub experimental: bool,
    pub fields: Vec<ProviderField>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ProviderField {
    pub id: String,
    pub name: String,
    pub help: String,
    pub secret: bool,
    pub required: bool,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned(later::crud::<Connection, NewConnection, EditConnection>(
            "/connections",
            "connections",
        ))
        .planned([
            later::list::<Repo>("/connections/{id}/repos", "Repositories it can see"),
            later::list::<Branch>("/connections/{id}/branches", "Branches of a repository"),
            later::list::<Provider>("/providers", "Every integration and the fields it needs"),
        ])
}
