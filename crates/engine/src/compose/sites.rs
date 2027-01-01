//! The addresses of Compose projects.

use podnest_actions::areas::compose::{StackSettings, Web, page_addresses};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, services},
    kinds::ServiceKind,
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
    let named =
        webs.iter().find(|web| web.host.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(host)));
    let by_port = || webs.iter().find(|web| Some(i64::from(web.port)) == port);
    named.or_else(by_port).or(webs.first())
}

/// What is wrong if a domain leads to no page of the project, or to another than its port says.
/// The first is true if visitors see nothing at all.
pub(crate) fn wrong_page(
    service: &services::Model,
    deploy: &deploys::Model,
    domain: &domains::Model,
) -> Option<(bool, String)> {
    if domain.redirect_to.is_some() {
        return None;
    }
    // One-click services have no settings for their pages.
    let can_choose = service.kind == ServiceKind::Compose;
    missing(&pages(deploy), &domain.host, domain.port, can_choose)
}

fn missing(
    webs: &[Web],
    host: &str,
    port: Option<i64>,
    can_choose: bool,
) -> Option<(bool, String)> {
    let Some(web) = choose(webs, host, port) else {
        let text = format!(
            "This project has no page that visitors can open, so {host} shows nothing. Add the \
             port of a website to the Compose file, under `ports` or `expose`, and deploy again."
        );
        return Some((true, text));
    };
    let port = port?;
    if port == i64::from(web.port) {
        return several(webs, web, host, can_choose).map(|text| (false, text));
    }
    let all: Vec<String> =
        webs.iter().map(|web| format!("{} ({})", web.service, web.port)).collect();
    let text = format!(
        "No page of this project has the port {port}, so {host} shows {}. The pages are: {}.",
        web.service,
        all.join(", ")
    );
    Some((false, text))
}

/// A port says nothing if several services have it. Then only the first one gets the visitors.
fn several(webs: &[Web], shown: &Web, host: &str, can_choose: bool) -> Option<String> {
    if shown.host.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(host)) {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    for web in webs.iter().filter(|web| web.port == shown.port) {
        if !names.contains(&&*web.service) {
            names.push(&web.service);
        }
    }
    let how = if can_choose {
        format!(
            "To choose, write {host} under \"Only for this domain\" at the right page in the \
             settings of the project, and deploy again."
        )
    } else {
        "One-click services cannot choose another one yet.".to_owned()
    };
    (names.len() > 1).then(|| {
        format!(
            "Several services of this project have a page with the port {}: {}. {host} shows {}. \
             {how}",
            shown.port,
            names.join(", "),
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

/// The addresses below the apps domain. Every page has one, also if it has a domain too.
pub(crate) async fn addresses(
    engine: &Engine,
    server_id: &str,
    guards: &Guards,
) -> Result<Vec<Site>> {
    let Some(apps_domain) = &engine.config.apps_domain else { return Ok(Vec::new()) };
    let mut sites = Vec::new();
    for (service, deploy) in seen_at(engine, server_id).await? {
        let webs = pages(&deploy);
        for (web, host) in webs.iter().zip(page_addresses(&service.slug, apps_domain, &webs)) {
            if let Some(host) = host {
                let to = target(&service, &deploy, web);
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
        // As older versions saved it.
        webs[2].host = Some("Docs.Example.com".into());
        assert_eq!(choose(&webs, "docs.example.com", Some(80)), Some(&webs[2]));
    }

    #[test]
    fn a_port_that_several_services_have_is_said() {
        let mut webs = vec![Web::new("web", 80), Web::new("api", 80), Web::new("docs", 90)];
        let said = |webs: &[Web], port| missing(webs, "api.test", port, true);
        let (nothing, text) = said(&webs, Some(80)).unwrap();
        assert!(!nothing && text.contains("web, api") && text.contains("api.test shows web"));
        assert!(text.contains("Only for this domain"), "{text}");
        assert_eq!(said(&webs, Some(90)), None);
        assert_eq!(said(&webs, None), None);
        let (_, text) = missing(&webs, "api.test", Some(80), false).unwrap();
        assert!(!text.contains("Only for"), "{text}");
        webs[1].host = Some("API.test".into());
        assert_eq!(said(&webs, Some(80)), None);
        // One service that is there twice is still one.
        let twice = [Web::new("web", 80), Web::new("web", 80)];
        assert_eq!(said(&twice, Some(80)), None);
    }
}
