//! People and groups that a company sends by itself (SCIM 2.0).

use axum::http::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ScimToken {
    pub id: String,
    pub team_id: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewScimToken {
    pub team_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MadeScimToken {
    pub id: String,
    /// Shown only this once
    pub token: String,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned([
            later::list::<ScimToken>("/scim-tokens", "Tokens for SCIM"),
            later::change::<NewScimToken, MadeScimToken>(
                Method::POST,
                "/scim-tokens",
                "Create a token",
            ),
            later::act::<Id>(Method::DELETE, "/scim-tokens/{id}", "Delete a token"),
        ])
        .planned(resource("Users"))
        .planned(resource("Groups"))
}

/// The SCIM standard says what goes in and out, so it is not described here.
fn resource(name: &str) -> Vec<later::Planned> {
    let (all, one) = (format!("/scim/v2/{name}"), format!("/scim/v2/{name}/{{id}}"));
    let change = |method, path: &str, verb: &str| {
        later::change::<Value, Value>(method, path, &format!("{verb} SCIM {name}"))
    };
    vec![
        later::read::<Value>(&all, &format!("List SCIM {name}")),
        change(Method::POST, &all, "Create"),
        later::read::<Value>(&one, &format!("Read one of the SCIM {name}")),
        change(Method::PUT, &one, "Replace"),
        change(Method::PATCH, &one, "Change"),
        later::act::<Value>(Method::DELETE, &one, &format!("Delete SCIM {name}")),
    ]
}
