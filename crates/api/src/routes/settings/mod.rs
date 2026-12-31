//! Settings of the whole install, and its own name, logo and colors.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Target,
    areas::settings::{self, ChangeSettings, Logo},
    instance_team,
};
use podnest_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, PlanOnly, Query, Routes,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<ChangeSettings>(routes!(change))
        .read(routes!(branding))
        .read(routes!(logo))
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

/// The own name, logo and colors. Whatever is missing is Podnest's own.
#[derive(Debug, Serialize, ToSchema)]
pub struct Branding {
    pub name: Option<String>,
    /// The address of the picture. It changes with the picture.
    pub logo: Option<String>,
    /// Names from the dashboard's design, such as `button`, with colors such as `#ff5500`.
    pub colors: BTreeMap<String, String>,
}

/// The name, logo and colors, for everyone
///
/// The sign-in page shows them, so this needs no session. It must never show another setting.
#[utoipa::path(get, path = "/branding", operation_id = "read_branding",
    responses((status = 200, body = Branding)))]
async fn branding(State(state): State<AppState>) -> Answer<Branding> {
    let mut values = settings::read(state.cx.db.read()).await?;
    let mut take = |name: &str| values.remove(name).unwrap_or_default();
    let logo = saved_logo(&take("logo"));
    Ok(Json(Branding {
        name: take("name").as_str().map(str::to_owned),
        logo: logo.map(|logo| format!("{BASE}/branding/logo?v={}", logo.version())),
        colors: serde_json::from_value(take("colors")).unwrap_or_default(),
    }))
}

/// The own logo, for everyone
#[utoipa::path(get, path = "/branding/logo", operation_id = "read_logo",
    responses((status = 200, description = "A PNG, JPEG or WebP picture", body = Vec<u8>,
        content_type = "image/*")))]
async fn logo(State(state): State<AppState>) -> Result<Response, ApiError> {
    let values = settings::read(state.cx.db.read()).await?;
    let logo = values.get("logo").and_then(saved_logo).ok_or_else(|| Error::not_found("logo"))?;
    let headers = [
        ("content-type", logo.kind),
        // The browser must not guess another kind, nor run anything if the file is opened by itself.
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'none'; sandbox"),
        ("cache-control", "public, max-age=3600"),
    ];
    Ok((headers, logo.bytes).into_response())
}

fn saved_logo(value: &Value) -> Option<Logo> {
    Logo::parse(value.as_str()?).ok()
}
