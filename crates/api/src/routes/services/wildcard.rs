//! The one certificate for all addresses of the apps domain.

use axum::{Json, extract::State};
use podnest_actions::{Target, areas::domains::wildcard, instance_team};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{Answer, AppState, Caller};

#[derive(Debug, Serialize, ToSchema)]
pub struct WildcardCertificate {
    /// What it is for, such as `*.apps.example.com`. Empty if there is no apps domain
    pub host: Option<String>,
    /// `missing`, `ready` or `failed`. Single deploys only have an address when it is `ready`. It
    /// is `missing` until the first team connects the DNS account that holds the domain
    pub state: &'static str,
    /// In milliseconds. Podnest renews it by itself
    pub expires_at: Option<i64>,
    /// Why the last try failed and what helps. Also there if only the renewal failed
    pub problem: Option<String>,
}

/// The certificate for all addresses below the apps domain
#[utoipa::path(get, path = "/domains/wildcard", operation_id = "read_wildcard_certificate",
    responses((status = 200, body = WildcardCertificate)))]
pub async fn read(State(state): State<AppState>, caller: Caller) -> Answer<WildcardCertificate> {
    let db = state.cx.db.read();
    let target = Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "setting",
        id: None,
    };
    caller.require("settings.read", &target)?;
    let found = wildcard(db).await?.unwrap_or_default();
    let expires_at = found.expires_at.filter(|at| *at > state.cx.clock.now_ms());
    Ok(Json(WildcardCertificate {
        host: state.config.apps_domain.as_ref().map(|domain| format!("*.{domain}")),
        // Caddy's own authority gives any name one at once.
        state: match (state.config.tls_internal || expires_at.is_some(), &found.problem) {
            (true, _) => "ready",
            (false, Some(_)) => "failed",
            (false, None) => "missing",
        },
        expires_at,
        problem: found.problem,
    }))
}
