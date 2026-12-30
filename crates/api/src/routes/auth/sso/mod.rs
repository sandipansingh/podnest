//! Company login with OIDC and SAML.

use podnest_db::kinds::SsoKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{Routes, later};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SsoConnection {
    pub id: String,
    pub team_id: String,
    pub kind: SsoKind,
    pub name: String,
    pub domains: Vec<String>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewSsoConnection {
    pub team_id: String,
    pub kind: SsoKind,
    pub name: String,
    pub domains: Vec<String>,
    /// Depends on the kind. Secrets in it are never returned
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditSsoConnection {
    pub name: Option<String>,
    pub domains: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Redirect {
    pub url: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned(later::crud::<SsoConnection, NewSsoConnection, EditSsoConnection>(
            "/sso-connections",
            "company logins",
        ))
        .planned([
            later::read::<Redirect>("/sso/{connection}/start", "Go to the company's login page"),
            later::read::<Redirect>("/sso/{connection}/callback", "Come back from it"),
        ])
}
