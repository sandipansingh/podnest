//! The certificates that people brought, for the sites that use them, and those that Podnest got
//! for names with a star.

use std::collections::{BTreeSet, HashMap};

use podnest_actions::{
    areas::{
        base_domains::Bases,
        domains::ACTIVE,
        services::Found,
        site_rules::certificates::{OF_DATABASES, facts, open},
    },
    instance_team,
};
use podnest_core::Result;
use podnest_db::{
    entities::{certificates, domains, environments, projects, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use crate::{
    Engine,
    domains::star_certificates,
    routes::{Certificate, Site},
};

/// This long before one ends, Podnest gets a new one by itself. `domains` looks every hour.
const BEFORE_IT_ENDS: i64 = 3 * 60 * 60 * 1000;

/// Whether this domain chose a certificate that is good for it. It may still wait for its DNS, and
/// then `of` leaves it out.
pub(crate) async fn is_brought(engine: &Engine, domain: &domains::Model) -> Result<bool> {
    let db = engine.cx.db.read();
    let Some(id) = &domain.certificate_id else { return Ok(false) };
    let Some(row) = certificates::Entity::find_by_id(id).one(db).await? else { return Ok(false) };
    if row.expires_at - BEFORE_IT_ENDS <= engine.cx.clock.now_ms()
        || row.name.starts_with(OF_DATABASES)
        || !facts(&row.chain).is_ok_and(|facts| facts.covers(&domain.host))
    {
        return Ok(false);
    }
    let team = Found::find(db, &domain.service_id).await?.place.project.team_id;
    Ok(team == row.team_id)
}

/// The ones that domains of these sites chose.
///
/// Caddy uses a certificate for every site whose name is in it, whoever chose it. So one that is
/// also for a site of another team stays out, or that team's visitors would get it.
pub(crate) async fn of(engine: &Engine, sites: &[Site]) -> Result<Vec<Certificate>> {
    let db = engine.cx.db.read();
    let hosts = sites.iter().map(|site| &*site.host);
    // Other teams may wait for the same name. They have no say before it is theirs.
    let rows = domains::Entity::find()
        .filter(domains::Column::Host.is_in(hosts))
        .filter(domains::Column::Status.eq(ACTIVE));
    let rows = rows.all(db).await?;
    let chosen: BTreeSet<&str> =
        rows.iter().filter_map(|row| row.certificate_id.as_deref()).collect();
    let stars = star_certificates(engine, &rows).await?;
    if chosen.is_empty() && stars.is_empty() {
        return Ok(Vec::new());
    }
    let found = certificates::Entity::find().filter(certificates::Column::Id.is_in(chosen));
    let found = found.all(db).await?;

    let services_of = rows.iter().map(|row| &*row.service_id);
    let services = services::Entity::find().filter(services::Column::Id.is_in(services_of));
    let services = services.all(db).await?;
    let ids = services.iter().map(|service| &*service.environment_id);
    let environments = environments::Entity::find().filter(environments::Column::Id.is_in(ids));
    let environments = environments.all(db).await?;
    let ids = environments.iter().map(|environment| &*environment.project_id);
    let projects = projects::Entity::find().filter(projects::Column::Id.is_in(ids));
    let teams: HashMap<_, _> =
        projects.all(db).await?.into_iter().map(|project| (project.id, project.team_id)).collect();
    let teams: HashMap<_, _> = environments
        .into_iter()
        .filter_map(|environment| Some((environment.id, teams.get(&environment.project_id)?)))
        .collect();
    let teams: HashMap<_, _> = services
        .into_iter()
        .filter_map(|service| Some((service.id, *teams.get(&service.environment_id)?)))
        .collect();
    // The other addresses are Podnest's own: the dashboard, and those below the apps domain.
    let podnest = instance_team(db).await?;
    let own: HashMap<&str, &String> =
        rows.iter().filter_map(|row| Some((&*row.host, *teams.get(&row.service_id)?))).collect();
    // Those below the base domain of a project belong to the team of the star. Whatever an app is
    // called, the dashboard and the free addresses are Podnest's.
    let is_podnests = |host: &str| {
        let config = &engine.config;
        let below = |domain: &String| {
            host.strip_suffix(domain.as_str()).is_some_and(|name| name.ends_with('.'))
        };
        config.dashboard_domain.as_deref() == Some(host)
            || config.apps_domain.as_ref().is_some_and(below)
    };
    let hosts = sites.iter().map(|site| &*site.host).filter(|host| !is_podnests(host));
    let of_bases = Bases::load(db).await?.teams_of(db, hosts).await?;
    let owner =
        |host: &str| own.get(host).copied().or_else(|| of_bases.get(host)).unwrap_or(&podnest);

    let now = engine.cx.clock.now_ms();
    let mut good = stars;
    for row in found {
        if row.expires_at - BEFORE_IT_ENDS <= now || row.name.starts_with(OF_DATABASES) {
            continue;
        }
        let (facts, key) = match (facts(&row.chain), open(&engine.cx, &row)) {
            (Ok(facts), Ok(key)) => (facts, key),
            (Err(error), _) | (_, Err(error)) => {
                tracing::error!("the certificate {} cannot be read: {error}", row.id);
                continue;
            }
        };
        good.push((row.team_id, Certificate { id: row.id, chain: row.chain, key, facts }));
    }
    let is_usable = |(team, own): &(String, Certificate)| {
        let foreign =
            sites.iter().find(|site| own.facts.covers(&site.host) && owner(&site.host) != team);
        if let Some(site) = foreign {
            tracing::warn!("the certificate {} is also for {} of others", own.id, site.host);
        }
        foreign.is_none()
    };
    Ok(good.into_iter().filter(is_usable).map(|(_, own)| own).collect())
}
