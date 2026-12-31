//! The setting that lets Podnest restart an app that no longer answers.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    self_heal::{HealState, IN_A_DAY, IN_AN_HOUR, SetSelfHeal, blocker, is_on, seen},
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::kinds::ServiceKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<SetSelfHeal>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SelfHeal {
    /// Off by default
    pub on: bool,
    /// Why it does nothing for this app. Also when it was switched on before the reason came
    pub cannot: Option<String>,
    /// Podnest leaves the app alone until it answers again, because more restarts would not help
    pub gave_up: bool,
    /// When Podnest restarted the live version in the last 24 hours, the newest first
    pub restarts: Vec<i64>,
    /// How often it does that at most
    pub most_in_an_hour: usize,
    pub most_in_a_day: usize,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditSelfHeal {
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SelfHealState {
    pub on: bool,
}

/// Whether Podnest restarts an app that runs but no longer answers
#[utoipa::path(get, path = "/services/{id}/self-heal", operation_id = "read_self_heal",
    params(("id" = String, Path)), responses((status = 200, body = SelfHeal)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<SelfHeal> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::not_found("app").into());
    }
    let on = is_on(db, &id).await?;
    let seen = seen(db, &id)
        .await?
        .filter(|seen| found.service.live_deploy_id.as_ref() == Some(&seen.deploy_id));
    let seen = seen.unwrap_or_default();
    let day_ago = state.cx.clock.now_ms() - 24 * 60 * 60 * 1000;
    let mut restarts = seen.restarts;
    restarts.retain(|at| *at > day_ago);
    restarts.reverse();
    Ok(Json(SelfHeal {
        on,
        cannot: blocker(&found.service).map(str::to_owned),
        gave_up: on && seen.gave_up,
        restarts,
        most_in_an_hour: IN_AN_HOUR,
        most_in_a_day: IN_A_DAY,
    }))
}

/// Let Podnest restart an app that runs but no longer answers, or stop that
///
/// It needs three failed checks in a row, a minute apart. Any answer counts, also an error. An app
/// that a person stopped is never started.
#[utoipa::path(put, path = "/services/{id}/self-heal", operation_id = "set_self_heal",
    params(("id" = String, Path)), request_body = EditSelfHeal,
    responses((status = 200, body = Changed<SelfHealState>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditSelfHeal>,
) -> Result<ChangeAnswer<HealState>, ApiError> {
    caller.change(&state, plan, SetSelfHeal { service_id, on: edit.on }).await
}
