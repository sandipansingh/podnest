//! Moving over from Dokploy and Coolify.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewImport {
    pub team_id: String,
    /// Address of the old install
    pub url: Option<String>,
    pub token: Option<String>,
    /// An exported file instead of an address
    pub export: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Import {
    pub id: String,
    pub state: String,
    pub found: Vec<ImportItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ImportItem {
    pub kind: String,
    pub name: String,
    pub state: String,
    pub note: Option<String>,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::change::<NewImport, Id>(Method::POST, "/imports/dokploy", "Move over from Dokploy"),
        later::change::<NewImport, Id>(Method::POST, "/imports/coolify", "Move over from Coolify"),
        later::read::<Import>("/imports/{id}", "How far it is"),
    ])
}
