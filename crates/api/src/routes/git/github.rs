//! Connects GitHub in a few clicks. GitHub makes an app that belongs to the person and only works
//! for this install, so no key has to be copied:
//! <https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest>
//!
//! 1. The dashboard gets a form from `GET /git/github/new`, and the browser sends it to GitHub.
//! 2. GitHub makes the app and sends the browser to `/connect/github` of the dashboard, with `code`
//!    and `state`.
//! 3. The dashboard passes both to `POST /git/github/finish`, which saves the connection.
//! 4. The person chooses the repositories at the connection's `install_url`. Then GitHub sends the
//!    browser to `/connect/github` again, this time with `installation_id`.

use axum::{Json, extract::State};
use podnest_actions::{
    areas::connections::{ConnectionRef, CreateConnection, Fields, target_of},
    instance_team,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::kinds::ConnectionKind;
use podnest_integrations::git::finish_app;
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

/// As long as GitHub keeps the code.
const LASTS_MS: i64 = 60 * 60 * 1000;
const PLACE: &str = "github_app:state";
/// The longest name that GitHub takes.
const LONGEST_NAME: usize = 34;
/// Random letters at the end of the name. Without `l`, `o`, `0` and `1`, which look alike.
const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// Comes back from GitHub through the browser. It is sealed, so nobody can make one up, and it only
/// works for the person who started. Otherwise somebody could trick an Owner into connecting an app
/// of theirs.
#[derive(Debug, Serialize, Deserialize)]
struct Started {
    team_id: String,
    user_id: String,
    until: i64,
    /// Only for GitHub Enterprise Server. The dashboard does not offer it yet.
    url: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Start {
    team_id: String,
    /// The GitHub organization that the app is for. Empty means the person's own account
    organization: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GithubForm {
    /// Send a form with the method POST to this address, in the same window
    pub action: String,
    /// The value of the form's only field, `manifest`
    pub manifest: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FinishGithub {
    /// Both are in the address that GitHub sent the browser to
    pub code: String,
    pub state: String,
}

pub fn routes(routes: Routes) -> Routes {
    routes.read(routes!(start)).change::<CreateConnection>(routes!(finish))
}

/// Start connecting GitHub
#[utoipa::path(get, path = "/git/github/new", operation_id = "start_github",
    params(Start), responses((status = 200, body = GithubForm)))]
async fn start(
    State(state): State<AppState>,
    caller: Caller,
    Query(start): Query<Start>,
) -> Answer<GithubForm> {
    caller.require("connections.create", &target_of(&start.team_id, ""))?;
    let domain = state.config.dashboard_domain.as_deref().ok_or_else(|| {
        Error::conflict("Podnest needs a domain first, so that GitHub can reach it.")
    })?;
    let organization = start.organization.as_deref().map(str::trim).filter(|name| !name.is_empty());
    let place = match organization {
        None => "https://github.com/settings/apps/new".to_owned(),
        Some(name) if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => {
            format!("https://github.com/organizations/{name}/settings/apps/new")
        }
        Some(_) => {
            let message = "This is not the name of a GitHub organization.";
            return Err(Error::invalid("organization", message).into());
        }
    };
    let started = Started {
        team_id: start.team_id,
        user_id: caller.person()?.to_owned(),
        until: state.cx.clock.now_ms() + LASTS_MS,
        url: None,
    };
    let sealed = state.cx.secrets.seal(&serde_json::to_vec(&started).internal()?, PLACE)?;
    let action = Url::parse_with_params(&place, [("state", sealed)]).internal()?;
    let page = format!("https://{domain}/connect/github");
    let manifest = json!({
        "name": app_name(organization.unwrap_or(domain))?,
        "url": format!("https://{domain}"),
        "hook_attributes": { "url": format!("https://{domain}{BASE}/hooks/github") },
        "redirect_url": page,
        "setup_url": page,
        // Then it only works for the account that owns it.
        "public": false,
        "default_events": ["push", "pull_request"],
        "default_permissions": {
            // `actions` starts the workflow of an app that is built on GitHub.
            // `pull_requests` writes one comment with the address of a preview, and `checks` lets an
            // app wait for its tests.
            "actions": "write", "checks": "read", "contents": "read", "metadata": "read",
            "pull_requests": "write",
            "statuses": "write",
        },
    });
    Ok(Json(GithubForm { action: action.into(), manifest: manifest.to_string() }))
}

/// A name is taken once in all of GitHub, and an app only works for the account that owns it. So each
/// organization needs its own name, and so does connecting again after the first app is gone.
fn app_name(whose: &str) -> Result<String> {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).internal()?;
    let end: String =
        bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 32)])).collect();
    let room = LONGEST_NAME - "Podnest ".len() - " ".len() - end.len();
    let whose: String = whose.chars().take(room).collect();
    Ok(format!("Podnest {} {end}", whose.trim_end_matches(['-', '.'])))
}

/// Finish connecting GitHub. The connection has an `install_url` for choosing repositories
#[utoipa::path(post, path = "/git/github/finish", operation_id = "finish_github",
    request_body = FinishGithub, responses((status = 200, body = Changed<Id>)))]
async fn finish(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(finish): Body<FinishGithub>,
) -> Result<ChangeAnswer<ConnectionRef>, ApiError> {
    let started = read_state(&state, &finish.state)?;
    if started.user_id != caller.person()? || started.until < state.cx.clock.now_ms() {
        return Err(too_old().into());
    }
    // Checked before GitHub is asked, because the code works only once.
    caller.require("connections.create", &target_of(&started.team_id, ""))?;
    if plan.plan {
        let message =
            "This cannot be tried first, because GitHub gives out the app's key only once.";
        return Err(Error::conflict(message).into());
    }
    let first_team = instance_team(state.cx.db.read()).await? == started.team_id;
    let app = finish_app(&finish.code, started.url.as_deref(), first_team).await?;
    let settings: Fields =
        app.settings.into_iter().map(|(name, value)| (name, Some(value))).collect();
    let name = format!("GitHub {}", app.owner);
    let provider = "github".to_owned();
    let action =
        CreateConnection::new(started.team_id, ConnectionKind::Git, provider, name, settings);
    caller.change(&state, plan, action).await
}

fn read_state(state: &AppState, sealed: &str) -> Result<Started> {
    let plain = state.cx.secrets.open(sealed, PLACE).map_err(|_| too_old())?;
    serde_json::from_slice(&plain).map_err(|_| too_old())
}

fn too_old() -> Error {
    Error::invalid("state", "This took too long or was started by somebody else. Please try again.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_gets_a_name_of_its_own_that_github_takes() {
        let first = app_name("acme").unwrap();
        assert!(first.starts_with("Podnest acme ") && first.len() == "Podnest acme ".len() + 4);
        assert_ne!(first, app_name("acme").unwrap());
        // Exactly where it is cut stands a dot, which would look odd.
        let long = app_name("deploy.the-long-name.of.a-company.example.com").unwrap();
        assert!(long.starts_with("Podnest deploy.the-long-name "), "{long}");
        for whose in ["a", "acme-inc", "deploy.the-long-name.of.a-company.example.com"] {
            assert!(app_name(whose).unwrap().len() <= LONGEST_NAME, "{whose}");
        }
    }
}
