//! Settings of the whole install.

use std::collections::BTreeMap;

use axum::{Json, extract::State};
use podnest_actions::{
    Target,
    areas::settings::{self, ChangeSettings},
    instance_team,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, ApiError, AppState, Body, Caller, ChangeAnswer, PlanOnly, Query, Routes};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<ChangeSettings>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Settings {
    /// Set when Podnest was installed.
    pub dashboard_domain: Option<String>,
    /// Set when Podnest was installed. Every app gets an address below it.
    pub apps_domain: Option<String>,
    /// What was changed. Everything else has its default.
    pub values: BTreeMap<String, Value>,
}

/// The settings of this install
#[utoipa::path(get, path = "/settings", operation_id = "read_settings",
    responses((status = 200, body = Settings)))]
async fn read(State(state): State<AppState>, caller: Caller) -> Answer<Settings> {
    let db = state.cx.db.read();
    let target = Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "setting",
        id: None,
    };
    caller.require("settings.read", &target)?;
    Ok(Json(Settings {
        dashboard_domain: state.config.dashboard_domain.clone(),
        apps_domain: state.config.apps_domain.clone(),
        values: settings::read(db).await?,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditSettings {
    /// `null` puts a setting back to its default.
    pub values: BTreeMap<String, Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SettingsChanged {
    pub audit_event_id: String,
}

/// Change settings
#[utoipa::path(patch, path = "/settings", operation_id = "change_settings",
    request_body = EditSettings, responses((status = 200, body = SettingsChanged)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditSettings>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, ChangeSettings { values: edit.values }).await
}
