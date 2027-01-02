//! The addresses of a server, from the database.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::PoisonError,
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        app_sleep,
        base_domains::Bases,
        dashboard_addresses,
        deploys::{Addresses, is_https, stopped_apps},
        domains::parts_of,
        gate, request_logs,
        services::{Found, Reach},
        site_rules::{self, Rules},
        system::dashboard_names,
    },
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, environments, projects, services},
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, ExprTrait, QueryFilter},
    values::Json,
};
use serde_json::json;

use crate::{
    Engine, compose, deploy, outside_sites,
    routes::{Site, SiteTarget, Sleep, StaticPage},
    server_moves, spread,
};

/// The header that asks search engines not to list an address.
const NOT_LISTED: [&str; 2] = ["X-Robots-Tag", "noindex"];

/// Every address that leads somewhere now, also those of the servers behind this one.
pub async fn of(engine: &Engine, server_id: &str) -> Result<Vec<Site>> {
    let mut sites = own(engine, server_id).await?;
    let mut behind = spread::front::behind(engine, server_id).await?;
    for site in &sites {
        behind.remove(&site.host);
    }
    sites.extend(behind.into_values());
    Ok(sites)
}

/// Every address that leads to this server itself.
pub(crate) async fn own(engine: &Engine, server_id: &str) -> Result<Vec<Site>> {
    // By host, because each may be there only once.
    let mut sites = BTreeMap::new();
    let mut add = |site: Site| sites.insert(site.host.clone(), site);
    if server_id == LOCAL_SERVER {
        // First, so that an app wins if it has the same name.
        for site in outside_sites::sites(engine).await? {
            add(site);
        }
    }
    let mut live = live_of(engine, server_id, &[ServiceKind::App]).await?;
    live.retain(|(service, deploy)| Reach::lets_visitors_in(service, deploy));
    let stopped = stopped_apps(engine.cx.db.read()).await?;
    let app = |service: &services::Model, deploy, port| {
        if stopped.contains(&service.id) { stopped_page() } else { app(service, deploy, port) }
    };
    let guards = Guards::read(engine).await?;
    // Before the domains of people, which win over these.
    let bases = Bases::load(engine.cx.db.read()).await?;
    for (service, deploy) in &live {
        if let Some(host) = bases.address(service) {
            add(guards.free_site(&service.id, host, app(service, deploy, None)));
        }
    }
    for site in compose::addresses(engine, server_id, &guards, |service| bases.of(service)).await? {
        add(site);
    }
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
        if domain.is_off {
            add(switched_off(domain));
            continue;
        }
        let to = match domain.redirect_to {
            Some(to) => SiteTarget::Redirect(to),
            None => app(service, deploy, domain.port),
        };
        let headers = serde_json::from_value(domain.headers.0).unwrap_or_default();
        let path = Some(domain.path).filter(|path| path != "/");
        add(Site { path, ..guards.site(&service.id, domain.host, to, headers) });
    }
    for site in compose::own_domains(engine, server_id, &guards).await? {
        add(site);
    }
    // These come later, so they win. With a wildcard for all apps, another app's address and the
    // dashboard's pass the check of an own domain too. Not on another server: there, the address is
    // only a name that somebody led to it by hand, and may have added as a domain with settings.
    // The one that wins has no parts either.
    let mut free = Vec::new();
    let mut ours = HashSet::new();
    let mut add = |site: Site| {
        ours.insert(site.host.clone());
        sites.insert(site.host.clone(), site)
    };
    if let Some(domain) = &engine.config.apps_domain {
        for (service, deploy) in &live {
            let host = format!("{}.{domain}", service.slug);
            let to = app(service, deploy, None);
            free.push(guards.free_site(&service.id, host, to));
        }
    }
    let addresses =
        Addresses::load(engine.cx.db.read(), &engine.config, engine.cx.clock.now_ms(), []).await?;
    if let Some(domain) = addresses.domain(server_id) {
        let headers = BTreeMap::from([NOT_LISTED.map(str::to_owned).into()]);
        add(Site {
            host: format!("*.{domain}"),
            path: None,
            to: SiteTarget::Deploys,
            below: Vec::new(),
            part: None,
            headers,
            gate: None,
            log: None,
            sleep: None,
            rules: Rules::default(),
        });
    }
    let apps_domain = engine.config.apps_domain.as_deref();
    free.extend(compose::addresses(engine, server_id, &guards, |_| apps_domain).await?);
    for site in free {
        if server_id == LOCAL_SERVER || !sites.contains_key(&site.host) {
            ours.insert(site.host.clone());
            sites.insert(site.host.clone(), site);
        }
    }
    let mut parts = parts(engine, server_id, &live, &stopped, &guards).await?;
    parts.retain(|part| !ours.contains(&part.host));
    // Whatever the database says. Browsers may still send their sign-ins to these.
    for host in dashboard_names(engine.cx.db.read()).await? {
        sites.remove(&host);
        parts.retain(|part| part.host != host);
    }
    if server_id == LOCAL_SERVER
        && let Some(host) = engine.config.dashboard_domain.clone()
    {
        let headers = BTreeMap::new();
        let rules = dashboard_addresses::rules(engine.cx.db.read()).await?;
        let (gate, log, sleep) = (None, None, None);
        let to = SiteTarget::Dashboard;
        let dashboard = Site {
            host,
            path: None,
            to,
            below: Vec::new(),
            part: None,
            headers,
            gate,
            log,
            sleep,
            rules,
        };
        parts.retain(|part| part.host != dashboard.host);
        sites.insert(dashboard.host.clone(), dashboard);
    }
    Ok(sites.into_values().chain(parts).collect())
}

/// The other apps at paths of domains. Each has the rules of its own service, like at any address.
async fn parts(
    engine: &Engine,
    server_id: &str,
    live: &[(services::Model, deploys::Model)],
    stopped: &HashSet<String>,
    guards: &Guards,
) -> Result<Vec<Site>> {
    let db = engine.cx.db.read();
    let shared = domains::Entity::find()
        .filter(domains::Column::Status.eq("active"))
        .filter(domains::Column::IsOff.eq(false))
        .filter(domains::Column::RedirectTo.is_null())
        .filter(domains::Column::Parts.ne(Json(json!([]))))
        .all(db)
        .await?;
    let mut sites = Vec::new();
    for domain in shared {
        let Ok(owner) = Found::find_active(db, &domain.service_id).await else { continue };
        if owner.service.server_id != server_id {
            continue;
        }
        for part in parts_of(&domain) {
            let app = live.iter().find(|(service, _)| service.id == part.service_id);
            let mut to = None;
            if let Some((service, deploy)) = app {
                // It may have gone to another team, or to the bin, since then.
                let found = Found::find_active(db, &service.id).await.ok();
                let team = owner.place.project.team_id.as_str();
                let ours = found.is_some_and(|found| found.place.project.team_id == team);
                // Its sign-in would lead back to the app that has the rest of the domain.
                if ours && !guards.gates.contains(&service.id) {
                    to = Some(if stopped.contains(&service.id) {
                        stopped_page()
                    } else {
                        self::app(service, deploy, part.port.map(i64::from))
                    });
                }
            }
            let (host, path) = (domain.host.clone(), Some(part.path));
            let site = match to {
                Some(to) => guards.site(&part.service_id, host, to, BTreeMap::new()),
                // Never the other app: it would get what was meant for this one.
                None => Site { host, ..not_here() },
            };
            sites.push(Site { path, part: Some(part.strip), ..site });
        }
    }
    Ok(sites)
}

fn not_here() -> Site {
    Site {
        host: String::new(),
        path: None,
        to: SiteTarget::Page(StaticPage {
            status: 503,
            title: "This part of the site is not available".into(),
            message: "Its app does not run here, or it has a login gate.".into(),
            refresh_seconds: None,
        }),
        below: Vec::new(),
        part: None,
        headers: BTreeMap::new(),
        gate: None,
        log: None,
        sleep: None,
        rules: Rules::default(),
    }
}

/// What stands in front of every address of a service: its login gate and its rules. An address
/// without them is a way around them, so all are made here. The request log is here for the same
/// reason: it would miss the visits to that address.
pub(crate) struct Guards {
    gates: HashSet<String>,
    logs: HashSet<String>,
    may_sleep: HashSet<String>,
    asleep: HashSet<String>,
    rules: HashMap<String, Rules>,
}

impl Guards {
    async fn read(engine: &Engine) -> Result<Self> {
        let gates = gate::all_on(engine.cx.db.read()).await?;
        let logs = request_logs::all_on(engine.cx.db.read()).await?;
        let may_sleep = app_sleep::all(engine.cx.db.read()).await?.into_keys().collect();
        let asleep = app_sleep::asleep_apps(engine.cx.db.read()).await?;
        let rules = site_rules::all(&engine.cx).await?;
        Ok(Self { gates, logs, may_sleep, asleep, rules })
    }

    /// For an address below the apps domain, also of a preview. Search engines leave it out unless a
    /// person wants it, or set the header for it. This is never for a domain that a person added.
    pub(crate) fn free_site(&self, service_id: &str, host: String, to: SiteTarget) -> Site {
        let mut site = self.site(service_id, host, to, BTreeMap::new());
        let [name, value] = NOT_LISTED;
        let is_set = site.headers.keys().any(|own| own.eq_ignore_ascii_case(name));
        if !site.rules.searchable && !is_set {
            site.headers.insert(name.to_owned(), value.to_owned());
        }
        site
    }

    /// `headers` are those of a domain. They win over the same ones of its service.
    pub(crate) fn site(
        &self,
        service_id: &str,
        host: String,
        to: SiteTarget,
        mut headers: BTreeMap<String, String>,
    ) -> Site {
        let rules = self.rules.get(service_id).cloned().unwrap_or_default();
        for (name, value) in &rules.headers {
            if !headers.keys().any(|own| own.eq_ignore_ascii_case(name)) {
                headers.insert(name.clone(), value.clone());
            }
        }
        let gate = self.gates.get(service_id).cloned();
        let log = self.logs.get(service_id).cloned();
        let now = self.asleep.contains(service_id);
        // One that sleeps when this is switched off still has to wake up.
        let sleep = (now || self.may_sleep.contains(service_id))
            .then(|| Sleep { service_id: service_id.to_owned(), now });
        Site {
            host,
            path: None,
            to,
            below: Vec::new(),
            part: None,
            headers,
            gate,
            log,
            sleep,
            rules,
        }
    }
}

/// The apps that are not in the bin, each with its live deploy. One that just moved to another server
/// is still here for a while, with the version that it had then. One that is stopped or sleeps is left out.
pub async fn live(
    engine: &Engine,
    server_id: &str,
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let stopped = stopped_apps(engine.cx.db.read()).await?;
    let mut live = live_of(engine, server_id, &[ServiceKind::App]).await?;
    let asleep = app_sleep::asleep_apps(engine.cx.db.read()).await?;
    live.retain(|(service, _)| !stopped.contains(&service.id) && !asleep.contains(&service.id));
    Ok(live)
}

/// The containers of the apps that speak gRPC, with the port where they do. Another port of the app
/// may be a normal website. What a version was made with counts, because an older one may still speak
/// HTTP/1.
pub(crate) async fn speaks_grpc(engine: &Engine, server_id: &str) -> Result<HashMap<String, u16>> {
    let live = live_of(engine, server_id, &[ServiceKind::App]).await?;
    let grpc = live.into_iter().filter(|(_, deploy)| deploy.settings.0["grpc"] == true);
    Ok(grpc.map(|(_, deploy)| (deploy.id.clone(), deploy::port(&deploy))).collect())
}

fn stopped_page() -> SiteTarget {
    SiteTarget::Page(StaticPage {
        status: 503,
        title: "This site is stopped".into(),
        message: "Its owner can start it again.".into(),
        refresh_seconds: None,
    })
}

/// What a domain shows that a person switched off. Nothing of its app counts here: nobody has to sign
/// in for this page, and it wakes nothing.
pub(crate) fn switched_off(domain: domains::Model) -> Site {
    Site {
        host: domain.host,
        path: Some(domain.path).filter(|path| path != "/"),
        to: SiteTarget::Page(StaticPage {
            status: 503,
            title: "This address is switched off".into(),
            message: "Its owner can switch it on again.".into(),
            refresh_seconds: None,
        }),
        below: Vec::new(),
        part: None,
        headers: BTreeMap::new(),
        gate: None,
        log: None,
        sleep: None,
        rules: Rules::default(),
    }
}

/// The same for other kinds of services.
pub(crate) async fn live_of(
    engine: &Engine,
    server_id: &str,
    kinds: &[ServiceKind],
) -> Result<Vec<(services::Model, deploys::Model)>> {
    let db = engine.cx.db.read();
    let apps = || {
        services::Entity::find()
            .filter(services::Column::Kind.is_in(kinds.iter().copied()))
            .filter(services::Column::DeletedAt.is_null())
    };
    let soon = engine.soon.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let is_live = services::Column::LiveDeployId.is_not_null();
    let mut services = apps()
        .filter(services::Column::ServerId.eq(server_id))
        .filter(is_live.or(services::Column::Id.is_in(soon.keys())))
        .all(db)
        .await?;
    for service in &mut services {
        if service.live_deploy_id.is_none() {
            service.live_deploy_id = soon.get(&service.id).cloned();
        }
    }
    let still: HashMap<String, String> =
        server_moves::still_on(engine, server_id).await?.into_iter().collect();
    if !still.is_empty() {
        let moved = apps().filter(services::Column::Id.is_in(still.keys())).all(db).await?;
        services.extend(moved.into_iter().filter(|service| service.server_id != server_id).map(
            |service| services::Model {
                live_deploy_id: still.get(&service.id).cloned(),
                server_id: server_id.to_owned(),
                ..service
            },
        ));
    }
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
    let usual = deploy::port(deploy);
    let port = port.and_then(|port| port.try_into().ok()).unwrap_or(usual);
    SiteTarget::App {
        environment_id: service.environment_id.clone(),
        container: deploy.id.clone(),
        port,
        // The setting is about the app's own port.
        https: port == usual && is_https(deploy),
    }
}
