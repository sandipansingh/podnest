//! The names of Podnest itself. The server changes them, and `web` starts again with the new ones.

use std::time::Duration;

use axum::{Json, extract::State};
use podnest_actions::{
    Ref,
    areas::system::{self, ChangeOwnDomains, OwnDomains},
};
use podnest_core::Error;
use podnest_db::{entities::users, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::UpdateStatus;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query,
    engine_client::OwnName, later::Id,
};

const STARTS_WITHIN: Duration = Duration::from_secs(2 * 60);
/// `podnest-admin` waits at most 2 minutes for certificates, 3 for each start and 2 for the answer.
const ENDS_WITHIN: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Serialize, ToSchema)]
pub struct PodnestDomains {
    /// Where the dashboard is now. Empty in development.
    pub dashboard_domain: Option<String>,
    /// Every app gets an address below it.
    pub apps_domain: Option<String>,
    /// The last change, or the one that goes on. Its `tried` is the new domain of the dashboard.
    pub change: Option<UpdateStatus>,
}

#[derive(Debug, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NewPodnestDomains {
    /// Such as `deploy.example.com`.
    pub dashboard_domain: String,
    /// Such as `apps.example.com`. The dashboard cannot be under it.
    pub apps_domain: String,
}

impl NewPodnestDomains {
    fn read(&self) -> Result<OwnDomains, Error> {
        OwnDomains::read(&self.dashboard_domain, &self.apps_domain)
    }
}

/// The domains of Podnest itself, and how the last change of them went
#[utoipa::path(get, path = "/system/domains", operation_id = "read_podnest_domains",
    responses((status = 200, body = PodnestDomains)))]
pub async fn read(State(state): State<AppState>, caller: Caller) -> Answer<PodnestDomains> {
    let target = system::target(state.cx.db.read()).await?;
    caller.require("settings.read", &target)?;
    let folder = state.config.engine_socket.parent();
    let change = folder.and_then(|folder| UpdateStatus::read(folder, "domains", "change"));
    let now = state.cx.clock.now_ms();
    // It can name domains of other teams' apps.
    let sees_all = caller.require("*", &target).is_ok();
    Ok(Json(PodnestDomains {
        dashboard_domain: state.config.dashboard_domain.clone(),
        apps_domain: state.config.apps_domain.clone(),
        change: change.map(|change| {
            let mut change = if_cut_off(change, now);
            if change.state == "failed" && !sees_all {
                "Podnest keeps its domains. An Owner can see why.".clone_into(&mut change.message);
            }
            change
        }),
    }))
}

/// Nobody writes an end if the server lost power half way, or if nothing there takes requests.
fn if_cut_off(change: UpdateStatus, now: i64) -> UpdateStatus {
    let (longest, message) = match change.state.as_str() {
        "waiting" => (
            STARTS_WITHIN,
            "The server did not start the change. Run \"podnest-admin change-domain\" there.",
        ),
        "running" => {
            (ENDS_WITHIN, "The change was cut off. Podnest uses the domains that this page shows.")
        }
        _ => return change,
    };
    if now - change.at < longest.as_millis() as i64 {
        return change;
    }
    UpdateStatus { state: "failed".to_owned(), message: message.to_owned(), ..change }
}

/// Look whether other domains lead to this server, and which DNS records they need
///
/// Changes nothing. The first answer is about the dashboard, the second about the apps.
#[utoipa::path(get, path = "/system/domains/check", operation_id = "check_podnest_domains",
    params(NewPodnestDomains), responses((status = 200, body = Vec<OwnName>)))]
pub async fn check(
    State(state): State<AppState>,
    caller: Caller,
    Query(new): Query<NewPodnestDomains>,
) -> Answer<Vec<OwnName>> {
    // It makes the server ask addresses on the internet, so only whoever may change them.
    let target = system::target(state.cx.db.read()).await?;
    caller.require("*", &target)?;
    let names = new.read()?;
    names.check_free(state.cx.db.read()).await?;
    Ok(Json(state.engine.own_names(&names).await?))
}

/// Move the dashboard and the free addresses of apps to other domains
///
/// The server gets the certificates first, and keeps the old domains if that fails. Afterwards the
/// old ones stop.
#[utoipa::path(post, path = "/system/domains", operation_id = "change_podnest_domains",
    request_body = NewPodnestDomains, responses((status = 200, body = Changed<Id>)))]
pub async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPodnestDomains>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let now = (state.config.dashboard_domain.clone(), state.config.apps_domain.clone());
    let (Some(dashboard), Some(apps)) = now else {
        let message = "This Podnest was started without domains, so there are none to change.";
        return Err(Error::conflict(message).into());
    };
    let action = ChangeOwnDomains { to: new.read()?, from: OwnDomains { dashboard, apps } };
    caller.require("*", &system::target(state.cx.db.read()).await?)?;
    // The action only knows that some Owner has one.
    if action.to.dashboard != action.from.dashboard
        && let Ok(id) = caller.person()
        && let Some(person) = users::Entity::find_by_id(id).one(state.cx.db.read()).await?
        && person.password_hash.is_none()
    {
        let message = "Set a password in your account first. Passkeys and sign-in with other \
                       accounts stop at the new address, so you could not sign in there.";
        return Err(Error::conflict(message).into());
    }
    caller.change(&state, plan, action).await
}
