//! One-click services.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Template {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub source: String,
    pub license: String,
    pub checked_at: Option<i64>,
    pub check_result: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct TemplateDetails {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub source: String,
    pub license: String,
    pub definition: String,
    pub variables: Vec<TemplateVariable>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct TemplateVariable {
    pub name: String,
    pub default: Option<String>,
    pub secret: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct InstallTemplate {
    pub environment_id: String,
    pub name: String,
    pub server_id: Option<String>,
    pub variables: std::collections::BTreeMap<String, String>,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<Template>("/templates", "All one-click services"),
        later::read::<TemplateDetails>("/templates/{slug}", "One of them"),
        later::change::<InstallTemplate, Id>(
            Method::POST,
            "/templates/{slug}/install",
            "Install it",
        ),
        later::act::<Id>(
            Method::POST,
            "/services/{id}/update",
            "Update it, and go back if it breaks",
        ),
    ])
}
