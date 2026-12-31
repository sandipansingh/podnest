//! What a connection to a Git host can see. The connections themselves are in `routes/connections`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Routes, later};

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

pub fn routes() -> Routes {
    Routes::new().planned([
        later::list::<Repo>("/connections/{id}/repos", "Repositories it can see"),
        later::list::<Branch>("/connections/{id}/branches", "Branches of a repository"),
    ])
}
