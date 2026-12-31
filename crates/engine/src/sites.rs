//! The addresses of a server, from the database.

use std::collections::{BTreeMap, HashMap, HashSet};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{deploys::stopped_apps, gate},
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, environments, projects, services},
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use crate::{
    Engine, compose, deploy,
    routes::{Site, SiteTarget, StaticPage},
};

/// Every address that leads somewhere now.
pub async fn of(engine: &Engine, server_id: &str) -> Result<Vec<Site>> {
    // By host, because each may be there only once.
    let mut sites = BTreeMap::new();
    let mut add = |site: Site| sites.insert(site.host.clone(), site);
    let live = live_of(engine, server_id, &[ServiceKind::App]).await?;
    let stopped = stopped_apps(engine.cx.db.read()).await?;
    let app = |service: &services::Model, deploy, port| {
        if stopped.contains(&service.id) { stopped_page() } else { app(service, deploy, port) }
    };
    // Every address of a service needs its gate, or that address is a way around it.
    let gated = gate::all_on(engine.cx.db.read()).await?;
    let gate = |service: &services::Model| gated.get(&service.id).cloned();
    let ids: Vec<&str> = live.iter().map(|(service, _)| &*service.id).collect();
    let of_apps = domains::Entity::find()
        .filter(domains::Column::ServiceId.is_in(ids))
        // The other states wait for the person to prove that the domain is theirs.
        .filter(domains::Column::Status.eq("active"))
        .all(engine.cx.db.read())
        .await?;
    let by_id: HashMap<&str, _> = live.iter().map(|(s, d)| (&*s.id, (s, d))).collect();
    for domain in of_apps {
        let Some((service, deploy)) = by_id.get(&*domain.service_id) else { continue };
        let to = match domain.redirect_to {
            Some(to) => SiteTarget::Redirect(to),
            None => app(service, deploy, domain.port),
        };
        let headers = serde_json::from_value(domain.headers.0).unwrap_or_default();
        add(Site { host: domain.host, to, headers, gate: gate(service) });
    }
    for site in compose::own_domains(engine, server_id).await? {
        add(site);
    }
    // These come later, so they win. With a wildcard for all apps, another app's address and the
    // dashboard's pass the check of an own domain too.
    if let Some(domain) = &engine.config.apps_domain {
        for (service, deploy) in &live {
            let host = format!("{}.{domain}", service.slug);
            let to = app(service, deploy, None);
            add(Site { host, to, headers: BTreeMap::new(), gate: gate(service) });
        }
    }
    for site in compose::addresses(engine, server_id).await? {
        add(site);
    }
    if server_id == LOCAL_SERVER
        && let Some(host) = engine.config.dashboard_domain.clone()
    {
        add(Site { host, to: SiteTarget::Dashboard, headers: BTreeMap::new(), gate: None });
    }
    Ok(sites.into_values().collect())
}

/// The apps that are not in the bin, each with its live deploy.
pub async fn live(
    engine: &Engine,
    server_id: &str,
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let stopped = stopped_apps(engine.cx.db.read()).await?;
    let mut live = live_of(engine, server_id, &[ServiceKind::App]).await?;
    live.retain(|(service, _)| !stopped.contains(&service.id));
    Ok(live)
}

fn stopped_page() -> SiteTarget {
    SiteTarget::Page(StaticPage {
        status: 503,
        title: "This site is stopped".into(),
        message: "Its owner can start it again.".into(),
        refresh_seconds: None,
    })
}

/// The same for other kinds of services.
pub(crate) async fn live_of(
    engine: &Engine,
    server_id: &str,
    kinds: &[ServiceKind],
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let db = engine.cx.db.read();
    let services = services::Entity::find()
        .filter(services::Column::ServerId.eq(server_id))
        .filter(services::Column::Kind.is_in(kinds.iter().copied()))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null())
        .all(db)
        .await?;
    let projects: HashSet<String> = projects::Entity::find()
        .filter(projects::Column::DeletedAt.is_null())
        .all(db)
        .await?
        .into_iter()
        .map(|project| project.id)
        .collect();
    let environments: HashSet<String> = environments::Entity::find()
        .filter(environments::Column::DeletedAt.is_null())
        .all(db)
        .await?
        .into_iter()
        .filter(|environment| projects.contains(&environment.project_id))
        .map(|environment| environment.id)
        .collect();
    let ids = services.iter().filter_map(|service| service.live_deploy_id.clone());
    let deploys = deploys::Entity::find().filter(deploys::Column::Id.is_in(ids)).all(db).await?;
    let mut deploys: HashMap<String, deploys::Model> =
        deploys.into_iter().map(|deploy| (deploy.id.clone(), deploy)).collect();
    Ok(services
        .into_iter()
        .filter(|service| environments.contains(&service.environment_id))
        .filter_map(|service| {
            let deploy = deploys.remove(service.live_deploy_id.as_deref()?)?;
            Some((service, deploy))
        })
        .collect())
}

fn app(service: &services::Model, deploy: &deploys::Model, port: Option<i64>) -> SiteTarget {
    SiteTarget::App {
        environment_id: service.environment_id.clone(),
        container: deploy.id.clone(),
        port: port.and_then(|port| port.try_into().ok()).unwrap_or_else(|| deploy::port(deploy)),
    }
}
