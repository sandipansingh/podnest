//! The addresses of Compose projects.

use std::collections::HashSet;

use podnest_actions::areas::compose::{StackSettings, Web, page_addresses};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::{plan::container_name, repair::seen_at};
use crate::{
    Engine,
    routes::{Below, Site, SiteTarget, StaticPage},
    sites::{Guards, switched_off},
};

/// The pages of a live version. They were worked out when it was deployed.
fn pages(deploy: &deploys::Model) -> Vec<Web> {
    StackSettings::read(&deploy.settings.0).map(|settings| settings.web).unwrap_or_default()
}

fn target(service: &services::Model, live: &deploys::Model, web: &Web) -> SiteTarget {
    if StackSettings::read(&service.settings.0).is_ok_and(|settings| settings.stopped) {
        return SiteTarget::Page(StaticPage {
            status: 503,
            title: "This site is stopped".into(),
            message: "Its owner can start it again.".into(),
            refresh_seconds: None,
        });
    }
    let settings = StackSettings::read(&live.settings.0).unwrap_or_default();
    let name = || container_name(&service.id, &web.service);
    // On a Docker Swarm, a project has a network of its own, and one name for all copies.
    let (network, container) = if settings.swarm {
        (&service.id, name())
    } else {
        let door = settings.doors.get(&web.service).cloned();
        (&service.environment_id, door.unwrap_or_else(name))
    };
    SiteTarget::App { environment_id: network.clone(), container, port: web.port, https: web.https }
}

/// The names by which Caddy reaches the services that run several times.
pub(crate) async fn shared_names(engine: &Engine, server_id: &str) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for (service, deploy) in seen_at(engine, server_id).await? {
        let copies = StackSettings::read(&deploy.settings.0).unwrap_or_default().copies;
        for web in pages(&deploy).iter().filter(|web| copies.contains_key(&web.service)) {
            if let SiteTarget::App { container, .. } = target(&service, &deploy, web) {
                names.insert(container);
            }
        }
    }
    Ok(names)
}

/// The other pages that answer a part of this one's address.
fn below(service: &services::Model, live: &deploys::Model, webs: &[Web], main: &Web) -> Vec<Below> {
    let sharing = |web: &Web| {
        let shares = web.shares.as_ref().filter(|shares| shares.with(main))?;
        let SiteTarget::App { container, port, https, .. } = target(service, live, web) else {
            return None;
        };
        Some(Below { path: web.path.clone(), strip: shares.strip, container, port, https })
    };
    webs.iter().filter_map(sharing).collect()
}

/// What a domain says about where it leads.
struct Wish<'a> {
    host: &'a str,
    service: Option<&'a str>,
    port: Option<i64>,
}

impl<'a> Wish<'a> {
    fn of(domain: &'a domains::Model) -> Self {
        Self { host: &domain.host, service: domain.service.as_deref(), port: domain.port }
    }

    fn has_port(&self, web: &Web) -> bool {
        self.port == Some(i64::from(web.port))
    }

    /// Whether the settings of the project name this domain at the page.
    fn is_named(&self, web: &Web) -> bool {
        web.host.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(self.host))
    }

    /// The page that somebody chose for this domain, if the project still has it.
    fn chosen<'w>(&self, webs: &'w [Web]) -> Option<&'w Web> {
        let service = self.service?;
        let right =
            |web: &&Web| web.service == service && (self.port.is_none() || self.has_port(web));
        webs.iter().find(right)
    }

    /// The chosen page, then the one that names the domain, then the one with its port, then the
    /// first.
    fn page<'w>(&self, webs: &'w [Web]) -> Option<&'w Web> {
        self.chosen(webs)
            .or_else(|| webs.iter().find(|web| self.is_named(web)))
            .or_else(|| webs.iter().find(|web| self.has_port(web)))
            .or(webs.first())
    }
}

/// What is wrong if a domain leads to no page of the project, or to another than it says. The first
/// is true if visitors see nothing at all.
pub(crate) fn wrong_page(
    deploy: &deploys::Model,
    domain: &domains::Model,
) -> Option<(bool, String)> {
    if domain.redirect_to.is_some() {
        return None;
    }
    missing(&pages(deploy), &Wish::of(domain))
}

fn missing(webs: &[Web], wish: &Wish) -> Option<(bool, String)> {
    let host = wish.host;
    let Some(web) = wish.page(webs) else {
        let text = format!(
            "This project has no page that visitors can open, so {host} shows nothing. Add the \
             port of a website to the Compose file, under `ports` or `expose`, and deploy again."
        );
        return Some((true, text));
    };
    if wish.chosen(webs).is_some() {
        return None;
    }
    let wanted = match (wish.service, wish.port) {
        (Some(service), Some(port)) => format!("{service} ({port})"),
        (Some(service), None) => service.to_owned(),
        (None, Some(port)) if !wish.has_port(web) => format!("the port {port}"),
        (None, Some(_)) => return several(webs, web, wish).map(|text| (false, text)),
        (None, None) => return None,
    };
    let all: Vec<String> =
        webs.iter().map(|web| format!("{} ({})", web.service, web.port)).collect();
    let text = format!(
        "This project has no page with {wanted}, so {host} shows {}. The pages are: {}.",
        web.service,
        all.join(", ")
    );
    Some((false, text))
}

/// A port says nothing if several services have it. Then only the first one gets the visitors.
fn several(webs: &[Web], shown: &Web, wish: &Wish) -> Option<String> {
    if wish.is_named(shown) {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    for web in webs.iter().filter(|web| web.port == shown.port) {
        if !names.contains(&&*web.service) {
            names.push(&web.service);
        }
    }
    (names.len() > 1).then(|| {
        format!(
            "Several services of this project have a page with the port {}: {}. {} shows {}. Change \
             the domain to choose its page.",
            shown.port,
            names.join(", "),
            wish.host,
            shown.service
        )
    })
}

/// The domains people added to their projects.
pub(crate) async fn own_domains(
    engine: &Engine,
    server_id: &str,
    guards: &Guards,
) -> Result<Vec<Site>> {
    let live = seen_at(engine, server_id).await?;
    let ids: Vec<&str> = live.iter().map(|(service, _)| &*service.id).collect();
    let rows = domains::Entity::find()
        .filter(domains::Column::ServiceId.is_in(ids))
        // The other states wait for the person to prove that the domain is theirs.
        .filter(domains::Column::Status.eq("active"))
        .all(engine.cx.db.read())
        .await?;
    let mut sites = Vec::new();
    for domain in rows {
        let Some((service, deploy)) = live.iter().find(|(s, _)| s.id == domain.service_id) else {
            continue;
        };
        if domain.is_off {
            sites.push(switched_off(domain));
            continue;
        }
        let mut parts = Vec::new();
        let to = match &domain.redirect_to {
            Some(to) => SiteTarget::Redirect(to.clone()),
            None => {
                let webs = pages(deploy);
                let Some(web) = Wish::of(&domain).page(&webs) else { continue };
                parts = below(service, deploy, &webs, web);
                target(service, deploy, web)
            }
        };
        let headers = serde_json::from_value(domain.headers.0).unwrap_or_default();
        let path = Some(domain.path).filter(|path| path != "/");
        sites.push(Site {
            path,
            below: parts,
            ..guards.site(&service.id, domain.host, to, headers)
        });
    }
    Ok(sites)
}

/// The addresses below the apps domain, or below the base domain of the project: `base` says which.
/// Every page has one, also if it has a domain too.
pub(crate) async fn addresses<'a>(
    engine: &Engine,
    server_id: &str,
    guards: &Guards,
    base: impl Fn(&services::Model) -> Option<&'a str>,
) -> Result<Vec<Site>> {
    let mut sites = Vec::new();
    for (service, deploy) in seen_at(engine, server_id).await? {
        let Some(domain) = base(&service) else { continue };
        let webs = pages(&deploy);
        for (web, host) in webs.iter().zip(page_addresses(&service.slug, domain, &webs)) {
            if let Some(host) = host {
                let to = target(&service, &deploy, web);
                let below = below(&service, &deploy, &webs, web);
                sites.push(Site { below, ..guards.free_site(&service.id, host, to) });
            }
        }
    }
    Ok(sites)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wish<'a>(host: &'a str, service: Option<&'a str>, port: Option<i64>) -> Wish<'a> {
        Wish { host, service, port }
    }

    #[test]
    fn a_domain_finds_its_page() {
        let mut webs = vec![Web::new("web", 80), Web::new("api", 90), Web::new("docs", 90)];
        webs.push(Web::new("docs", 91));
        webs[2].host = Some("docs.example.com".into());
        let page = |host: &str, service, port| {
            wish(host, service, port).page(&webs).map(|web| (&*web.service, web.port))
        };
        assert_eq!(page("docs.example.com", None, Some(80)), Some(("docs", 90)));
        // As older versions saved it in the settings.
        assert_eq!(page("Docs.Example.com", None, Some(80)), Some(("docs", 90)));
        assert_eq!(page("a.example.com", None, Some(90)), Some(("api", 90)));
        assert_eq!(page("a.example.com", None, Some(1)), Some(("web", 80)));
        assert_eq!(page("a.example.com", None, None), Some(("web", 80)));
        assert_eq!(wish("a", None, None).page(&[]), None);
        // What somebody chose for the domain wins.
        assert_eq!(page("a.example.com", Some("docs"), Some(90)), Some(("docs", 90)));
        assert_eq!(page("a.example.com", Some("docs"), Some(91)), Some(("docs", 91)));
        assert_eq!(page("a.example.com", Some("docs"), None), Some(("docs", 90)));
        assert_eq!(page("docs.example.com", Some("web"), Some(80)), Some(("web", 80)));
        // It is gone from the file.
        assert_eq!(page("a.example.com", Some("old"), Some(90)), Some(("api", 90)));
    }

    #[test]
    fn a_domain_says_when_another_page_is_shown() {
        let mut webs = vec![Web::new("web", 80), Web::new("api", 80), Web::new("docs", 90)];
        let said = |webs: &[Web], service, port| missing(webs, &wish("api.test", service, port));
        let (nothing, text) = said(&webs, None, Some(80)).unwrap();
        assert!(!nothing && text.contains("web, api") && text.contains("api.test shows web"));
        assert_eq!(said(&webs, Some("web"), Some(80)), None);
        assert_eq!(said(&webs, Some("api"), Some(80)), None);
        assert_eq!(said(&webs, None, Some(90)), None);
        assert_eq!(said(&webs, None, None), None);
        let (nothing, text) = said(&webs, Some("old"), Some(80)).unwrap();
        assert!(!nothing && text.contains("old (80)") && text.contains("shows web"), "{text}");
        assert!(said(&[], Some("web"), None).unwrap().0);
        webs[1].host = Some("API.test".into());
        assert_eq!(said(&webs, None, Some(80)), None);
        // One service that is there twice is still one.
        let twice = [Web::new("web", 80), Web::new("web", 80)];
        assert_eq!(said(&twice, None, Some(80)), None);
    }
}
