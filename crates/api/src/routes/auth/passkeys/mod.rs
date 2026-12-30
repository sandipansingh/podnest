//! Passkeys of the signed-in person, and signing in with one.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Passkey {
    pub id: String,
    pub name: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Challenge {
    pub id: String,
    /// For `navigator.credentials` in the browser
    pub options: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct PasskeyAnswer {
    pub challenge_id: String,
    pub name: Option<String>,
    pub credential: Value,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<Passkey>("/me/passkeys", "Your passkeys"),
        later::act::<Challenge>(Method::POST, "/me/passkeys/start", "Start adding a passkey"),
        later::change::<PasskeyAnswer, Id>(Method::POST, "/me/passkeys", "Add a passkey"),
        later::act::<Id>(Method::DELETE, "/me/passkeys/{id}", "Remove a passkey"),
        later::act::<Challenge>(
            Method::POST,
            "/sign-in/passkey/start",
            "Start signing in with a passkey",
        ),
        later::change::<PasskeyAnswer, Id>(
            Method::POST,
            "/sign-in/passkey",
            "Sign in with a passkey",
        ),
    ])
}
