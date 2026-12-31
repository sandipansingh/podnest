//! The rule that everyone in a team needs two-factor codes.

use axum::extract::{Path, State};
use podnest_actions::{
    Ref,
    areas::two_factor::team::{RequireTwoFactor, requiring, without_codes},
};
use podnest_core::Error;
use podnest_db::{entities::users, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::whole_team;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn add(routes: Routes) -> Routes {
    routes.read(routes!(read)).change::<RequireTwoFactor>(routes!(change))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamTwoFactor {
    pub required: bool,
    /// Who has no codes and so could not reach the team. Only for those who may change the rule,
    /// empty for everyone else.
    pub without_codes: Vec<Without>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = WithoutCodes)]
pub struct Without {
    pub id: String,
    pub name: String,
}

/// Whether everyone in the team needs two-factor codes
#[utoipa::path(get, path = "/teams/{id}/two-factor", operation_id = "read_team_two_factor",
    params(("id" = String, Path)), responses((status = 200, body = TeamTwoFactor)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<TeamTwoFactor> {
    let team = whole_team(&id, "team");
    caller.require("teams.read", &team)?;
    let db = state.cx.db.read();
    let allowed = |permission| caller.access.allows(permission, &team);
    let people = match allowed("teams.update") && allowed("sso.update") {
        true => without_codes(db, &id).await?,
        false => Vec::new(),
    };
    let without_codes =
        people.into_iter().map(|user| Without { id: user.id, name: user.name }).collect();
    let required = !requiring(db, &[id]).await?.is_empty();
    Ok(axum::Json(TeamTwoFactor { required, without_codes }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct TeamTwoFactorRule {
    pub required: bool,
}

/// Require two-factor codes of everyone in a team
///
/// Whoever has none can still sign in, but reaches nothing of the team until they set them up. That
/// goes for their API keys too.
#[utoipa::path(put, path = "/teams/{id}/two-factor", operation_id = "require_team_two_factor",
    params(("id" = String, Path)), request_body = TeamTwoFactorRule,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(team_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(rule): Body<TeamTwoFactorRule>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = RequireTwoFactor { team_id, required: rule.required };
    if rule.required
        && caller.access.allows("sso.update", &whole_team(&action.team_id, "team"))
        && let Ok(person) = caller.person()
    {
        let user = users::Entity::find_by_id(person).one(state.cx.db.read()).await?;
        if user.is_none_or(|user| user.totp_sealed.is_none()) {
            let message = "First switch on two-factor codes for your own account. Otherwise you \
                           could not reach the team yourself.";
            return Err(Error::conflict(message).into());
        }
    }
    caller.change(&state, plan, action).await
}
