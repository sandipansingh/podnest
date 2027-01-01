//! The addresses of Compose projects.

use podnest_actions::areas::compose::{StackSettings, Web, address};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::{plan::container_name, repair::seen_at};
use crate::{
    Engine,
    routes::{Site, SiteTarget, StaticPage},
    sites::Guards,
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
    SiteTarget::App { environment_id: network.clone(), container, port: web.port }
}

/// The page a domain leads to: the one that names it, then the one with its port, then the first.
fn choose<'a>(webs: &'a [Web], host: &str, port: Option<i64>) -> Option<&'a Web> {
    let named = webs.iter().find(|web| web.host.as_deref() == Some(host));
    let by_port = || webs.iter().find(|web| Some(i64::from(web.port)) == port);
    named.or_else(by_port).or(webs.first())
}

/// What is wrong if a domain leads to no page of the project, or to another than its port says.
/// The first is true if visitors see nothing at all.
pub(crate) fn wrong_page(
    deploy: &deploys::Model,
    domain: &domains::Model,
) -> Option<(bool, String)> {
    if domain.redirect_to.is_some() {
        return None;
    }
    missing(&pages(deploy), &domain.host, domain.port)
}

fn missing(webs: &[Web], host: &str, port: Option<i64>) -> Option<(bool, String)> {
    let Some(web) = choose(webs, host, port) else {
        let text = format!(
            "This project has no page that visitors can open, so {host} shows nothing. Add the \
             port of a website to the Compose file, under `ports` or `expose`, and deploy again."
        );
        return Some((true, text));
    };
    let port = port.filter(|port| *port != i64::from(web.port))?;
    let all: Vec<String> =
        webs.iter().map(|web| format!("{} ({})", web.service, web.port)).collect();
    let text = format!(
        "No page of this project has the port {port}, so {host} shows {}. The pages are: {}.",
        web.service,
        all.join(", ")
    );
    Some((false, text))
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
        let to = match domain.redirect_to {
            Some(to) => SiteTarget::Redirect(to),
            None => match choose(&pages(deploy), &domain.host, domain.port) {
                Some(web) => target(service, deploy, web),
                None => continue,
            },
        };
        let headers = serde_json::from_value(domain.headers.0).unwrap_or_default();
        let path = Some(domain.path).filter(|path| path != "/");
        sites.push(Site { path, ..guards.site(&service.id, domain.host, to, headers) });
    }
    Ok(sites)
}

/// The addresses below the apps domain, or below the base domain of the project: `below` says which.
/// Every page has one, also if it has a domain too.
pub(crate) async fn addresses<'a>(
    engine: &Engine,
    server_id: &str,
    guards: &Guards,
    below: impl Fn(&services::Model) -> Option<&'a str>,
) -> Result<Vec<Site>> {
    let mut sites = Vec::new();
    for (service, deploy) in seen_at(engine, server_id).await? {
        let Some(domain) = below(&service) else { continue };
        for (number, web) in pages(&deploy).into_iter().enumerate() {
            let web = Web { host: None, ..web };
            if let Some(host) = address(&service.slug, domain, &web, number) {
                let to = target(&service, &deploy, &web);
                sites.push(guards.free_site(&service.id, host, to));
            }
        }
    }
    Ok(sites)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_finds_its_page() {
        let mut webs = vec![Web::new("web", 80), Web::new("api", 90), Web::new("docs", 90)];
        webs[2].host = Some("docs.example.com".into());
        let name = |host: &str, port| choose(&webs, host, port).map(|web| web.service.as_str());
        assert_eq!(name("docs.example.com", Some(80)), Some("docs"));
        assert_eq!(name("a.example.com", Some(90)), Some("api"));
        assert_eq!(name("a.example.com", Some(1)), Some("web"));
        assert_eq!(name("a.example.com", None), Some("web"));
        assert_eq!(choose(&[], "a", None), None);
    }
}
