//! When the registrations of domains end, as far as their registries tell.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::{
        domain_ends::{self as area, EndState, SetDomainEnds, look_up},
        domains::ACTIVE,
    },
};
use podnest_db::{
    entities::{domains, services, teams},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Places, PlanOnly, Query,
    Routes, later::Id,
};

pub fn routes() -> Routes {
    Routes::new().read(routes!(list)).change::<SetDomainEnds>(routes!(set))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DomainRegistrations {
    /// Your teams in which you may see domains
    pub teams: Vec<RegistrationTeam>,
    /// The domains of the teams where it is on. The one that ends first comes first
    pub domains: Vec<DomainRegistration>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RegistrationTeam {
    pub id: String,
    pub name: String,
    /// Whether Podnest asks the registries about its domains
    pub on: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DomainRegistration {
    /// The registered name, such as `shop.com` for `www.shop.com`
    pub name: String,
    pub team_id: String,
    /// The domains of apps that belong to it
    pub hosts: Vec<String>,
    /// Empty until Podnest has asked
    pub state: Option<EndState>,
    /// When the registration ends, in milliseconds
    pub ends_at: Option<i64>,
    pub asked_at: Option<i64>,
}

/// When the registrations of your domains end
#[utoipa::path(get, path = "/domain-registrations", operation_id = "read_domain_registrations",
    responses((status = 200, body = DomainRegistrations)))]
async fn list(State(state): State<AppState>, caller: Caller) -> Answer<DomainRegistrations> {
    let db = state.cx.db.read();
    let on = area::teams(db).await?;
    let places = Places::load(db, &caller.access).await?;
    let ids = places.with(&caller.access, "domains.read", "domain");
    let rows = teams::Entity::find()
        .filter(teams::Column::Id.is_in(caller.access.team_ids()))
        .order_by_asc(teams::Column::Name)
        .all(db)
        .await?;
    let sees = |team: &teams::Model| {
        caller.access.allows("domains.read", &target(&team.id))
            || ids.iter().any(|id| places.get(id).is_some_and(|at| at.project.team_id == team.id))
    };
    let teams = rows.into_iter().filter(sees);
    let teams: Vec<_> = teams
        .map(|team| RegistrationTeam { on: on.contains(&team.id), id: team.id, name: team.name })
        .collect();

    let found = area::found(db).await?;
    let apps = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids.clone()))
        .filter(services::Column::DeletedAt.is_null());
    let apps: BTreeMap<_, _> =
        apps.all(db).await?.into_iter().map(|app| (app.id, app.environment_id)).collect();
    let rows = domains::Entity::find()
        .filter(domains::Column::ServiceId.in_subquery(Places::services(ids)))
        .filter(domains::Column::Status.eq(ACTIVE))
        .order_by_asc(domains::Column::Host);
    let mut all: BTreeMap<(String, String), DomainRegistration> = BTreeMap::new();
    for row in rows.all(db).await? {
        let place = apps.get(&row.service_id).and_then(|id| places.get(id));
        let Some(team_id) = place.map(|place| place.project.team_id.clone()) else { continue };
        if !on.contains(&team_id) {
            continue;
        }
        let Some((name, end)) = look_up(&row.host, &found) else { continue };
        let one =
            all.entry((team_id.clone(), name.to_owned())).or_insert_with(|| DomainRegistration {
                name: name.to_owned(),
                team_id,
                hosts: Vec::new(),
                state: end.map(|end| end.state),
                ends_at: end.and_then(|end| end.ends_at),
                asked_at: end.map(|end| end.asked_at),
            });
        // They come in order, and a host can have several paths.
        if one.hosts.last() != Some(&row.host) {
            one.hosts.push(row.host);
        }
    }
    let mut domains: Vec<_> = all.into_values().collect();
    domains.sort_by_key(|one| one.ends_at.unwrap_or(i64::MAX));
    Ok(Json(DomainRegistrations { teams, domains }))
}

fn target(team_id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "team",
        id: Some(team_id.to_owned()),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WatchRegistrations {
    pub on: bool,
}

/// Warn a team before the registration of one of its domains ends
///
/// Once it is on, the names of its domains go to their public registries.
#[utoipa::path(put, path = "/teams/{id}/domain-registrations",
    operation_id = "watch_domain_registrations", params(("id" = String, Path)),
    request_body = WatchRegistrations, responses((status = 200, body = Changed<Id>)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(team_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<WatchRegistrations>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SetDomainEnds { team_id, on: new.on }).await
}
