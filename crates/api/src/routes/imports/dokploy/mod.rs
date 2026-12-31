//! Moving over from Dokploy, with the file that its project export gives.
//!
//! The file format and how env vars refer to each other are taken over from Dokploy
//! (<https://github.com/Dokploy/dokploy>, Copyright 2026-present Dokploy Technology, Inc., Apache
//! License 2.0, see THIRD_PARTY.md) and rewritten in Rust.

mod bundle;
mod describe;
mod env;

use axum::extract::State;
use podnest_actions::{
    Target,
    areas::imports::{Imported, RunImport},
};
use podnest_core::{OrInternal, Result, Secret};
use serde::Deserialize;
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use self::bundle::Bundle;
pub(super) use self::describe::without_login;
use super::team_target;
use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

/// Turning a passphrase into a key takes 32 MB, so only one file is opened at a time.
static ONE_AT_A_TIME: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize, ToSchema)]
pub struct DokployExport {
    pub team_id: String,
    /// Where the services will run. Empty means the server Podnest is on.
    pub server_id: Option<String>,
    /// What is in the `.dokploy` file, as text or as JSON
    #[schema(value_type = serde_json::Value)]
    pub export: Bundle,
    /// The one that was chosen when the file was made
    #[schema(value_type = String)]
    pub passphrase: Secret,
}

/// Move over from Dokploy
///
/// Creates the project of an export with its environments, apps and databases. Nothing is deployed.
/// With `plan=true` it only shows what it would create and what cannot come over.
#[utoipa::path(post, path = "/imports/dokploy", operation_id = "import_from_dokploy",
    request_body = DokployExport, responses((status = 200, body = Changed<Id>)))]
pub async fn from_dokploy(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<DokployExport>,
) -> Result<ChangeAnswer<Imported>, ApiError> {
    // Before the work, so that nobody else can keep the server busy with it.
    let target: Target = team_target(&new.team_id);
    caller.require("projects.create", &target)?;
    let turn = ONE_AT_A_TIME.acquire().await.internal()?;
    let found = tokio::task::spawn_blocking(move || {
        // Held by the work itself, which goes on if the caller hangs up.
        let _turn = turn;
        bundle::open(new.export, &new.passphrase).and_then(|export| describe::describe(&export))
    })
    .await
    .internal()??;
    let mut run = RunImport::new(new.team_id, found);
    if let Some(server_id) = new.server_id {
        run.server_id = server_id;
    }
    caller.change(&state, plan, run).await
}
