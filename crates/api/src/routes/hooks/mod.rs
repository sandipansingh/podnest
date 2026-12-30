//! Messages from outside. Each one is checked by its own signature or token.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Routes, later};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Received {
    pub accepted: bool,
}

pub fn routes() -> Routes {
    Routes::new().planned([
        later::act::<Received>(Method::POST, "/hooks/github", "A message from GitHub"),
        later::act::<Received>(Method::POST, "/hooks/git/{connection}", "From another Git host"),
        later::act::<Received>(Method::POST, "/hooks/deploy/{token}", "Start a deploy"),
        later::act::<Received>(Method::POST, "/hooks/build/{deploy}", "An image built on GitHub"),
    ])
}
