//! Moving over from Coolify, by reading the old install through its API.
//!
//! What the API answers, and how env vars refer to each other, are taken over from Coolify
//! (<https://github.com/coollabsio/coolify>, Copyright 2025 Andras Bacsai, Apache License 2.0, see
//! THIRD_PARTY.md) and rewritten in Rust.

mod client;
mod describe;
mod env;
mod fields;

use std::{collections::HashSet, sync::Mutex, time::Duration};

use axum::extract::State;
use podnest_actions::{
    areas::imports::{Imported, RunImport},
    instance_team,
};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::network::Reach;
use serde::Deserialize;
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use super::team_target;
use crate::{ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

/// An install can be large and slow, and all of it is in memory while it is read.
static AT_ONCE: Semaphore = Semaphore::const_new(4);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// Teams with an import that is being read. One each, so that no team takes all the places.
static READING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

struct Turn(String);

impl Turn {
    fn take(team_id: &str) -> Result<Self> {
        let mut reading = READING.lock().unwrap_or_else(|broken| broken.into_inner());
        if reading.get_or_insert_default().insert(team_id.to_owned()) {
            return Ok(Self(team_id.to_owned()));
        }
        Err(Error::conflict("This team is already reading an install. Wait until that is done."))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut reading = READING.lock().unwrap_or_else(|broken| broken.into_inner());
        reading.get_or_insert_default().remove(&self.0);
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CoolifyInstall {
    pub team_id: String,
    /// Where the services will run. Empty means the server Podnest is on.
    pub server_id: Option<String>,
    /// Address of the Coolify dashboard, such as `https://coolify.example.com`
    pub url: String,
    /// An API token of Coolify with the permission `read:sensitive`. It is used once and never saved
    #[schema(value_type = String)]
    pub token: Secret,
    /// Names or UUIDs of the projects to bring over. Empty means all
    #[serde(default)]
    pub projects: Vec<String>,
}

/// Move over from Coolify
///
/// Reads an install through its API, and creates its projects with their environments, apps and
/// databases. Nothing is deployed, and nothing changes in Coolify. With `plan=true` it only shows
/// what it would create and what cannot come over.
#[utoipa::path(post, path = "/imports/coolify", operation_id = "import_from_coolify",
    request_body = CoolifyInstall, responses((status = 200, body = Changed<Id>)))]
pub async fn from_coolify(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<CoolifyInstall>,
) -> Result<ChangeAnswer<Imported>, ApiError> {
    // Before connecting, so that nobody else can make Podnest do it.
    caller.require("projects.create", &team_target(&new.team_id))?;
    let first_team = new.team_id == instance_team(state.cx.db.read()).await?;
    let team_turn = Turn::take(&new.team_id)?;
    let turn = tokio::time::timeout(LONGEST_WAIT, AT_ONCE.acquire()).await;
    let turn = turn
        .map_err(|_| {
            Error::conflict("Other imports are being read right now. Try again in a minute.")
        })?
        .internal()?;
    let reach = Reach::new(first_team);
    let install = client::read(&new.url, &new.token, &new.projects, reach).await?;
    let found = tokio::task::spawn_blocking(move || {
        // Held by the work itself, which goes on if the caller hangs up.
        let _turns = (team_turn, turn);
        describe::describe(&install)
    });
    let mut run = RunImport::new(new.team_id, found.await.internal()?);
    if let Some(server_id) = new.server_id {
        run.server_id = server_id;
    }
    caller.change(&state, plan, run).await
}
