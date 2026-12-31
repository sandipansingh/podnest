//! Turns sites into Caddy's own config, described at <https://caddyserver.com/docs/json/>.

use std::{collections::BTreeMap, net::Ipv4Addr};

use hyper::{
    StatusCode,
    header::{HeaderName, HeaderValue},
};
use podnest_core::{Error, Result};
use serde_json::{Value, json};

use super::{
    Site, SiteTarget, StaticPage, Tls,
    targets::{Targets, file_name, placeholder},
};
use crate::network::network_name;

/// The dashboard's container in Podnest's own network. The network is named so that no app can
/// take its place by using the same name in another network.
const DASHBOARD: &str = "podnest-web.podnest:3000";

/// Cloudflare always writes the visitor's address here, whatever the visitor sent.
const VISITOR_ADDRESS: &str = "Cf-Connecting-Ip";

/// Answers with a word that only this install knows, so that `domains` can tell whether a name
/// leads here, also through a proxy.
pub(crate) const HERE: &str = "/.well-known/podnest";

pub(super) fn config(sites: &[Site], tls: &Tls, here: &str) -> Result<Value> {
    let mut sites: Vec<&Site> = sites.iter().collect();
    // Caddy takes the first match, so exact names come before names with a star.
    sites.sort_by_key(|site| site.host.starts_with("*."));
    let hosts: Vec<&str> = sites.iter().map(|site| &*site.host).collect();
    let mut routes = sites.into_iter().map(|site| route(site, tls)).collect::<Result<Vec<_>>>()?;
    routes.push(nothing_here());
    if let Tls::Tunnel { from } = tls {
        routes.insert(0, only_https_through(*from));
    }

    let mut servers = json!({});
    let mut config = json!({
        // Without this, Caddy would open its default admin port, which apps could reach.
        "admin": { "listen": "unix//run/caddy/admin.sock" },
        "apps": {}
    });
    match tls {
        Tls::Off | Tls::Tunnel { .. } => {
            servers["main"] = json!({
                "listen": [":80"], "automatic_https": { "disable": true }, "routes": routes
            });
            let routes = servers["main"]["routes"].as_array_mut().expect("it was just made");
            routes.insert(0, leads_here(here));
        }
        Tls::Public { .. } | Tls::Internal => {
            // Caddy would put its own way to HTTPS before the check.
            let automatic = json!({ "disable_redirects": true });
            servers["main"] =
                json!({ "listen": [":443"], "automatic_https": automatic, "routes": routes });
            let mut plain = vec![leads_here(here), nothing_here()];
            if !hosts.is_empty() {
                plain.insert(1, to_https(json!({ "host": hosts })));
            }
            servers["plain"] = json!({ "listen": [":80"], "routes": plain });
        }
    }
    match tls {
        Tls::Off | Tls::Public { email: None } => {}
        Tls::Tunnel { from } => {
            let main = &mut servers["main"];
            main["trusted_proxies"] = json!({ "source": "static", "ranges": [from] });
            main["client_ip_headers"] = json!([VISITOR_ADDRESS]);
        }
        Tls::Public { email: Some(email) } => {
            config["apps"]["tls"] = issuers(json!([
                { "module": "acme", "email": email },
                { "module": "acme", "email": email, "ca": "https://acme.zerossl.com/v2/DV90" }
            ]));
        }
        Tls::Internal => {
            config["apps"]["tls"] = issuers(json!([{ "module": "internal" }]));
            config["apps"]["pki"] =
                json!({ "certificate_authorities": { "local": { "install_trust": false } } });
        }
    }
    config["apps"]["http"] = json!({ "grace_period": "30s", "servers": servers });
    Ok(config)
}

/// Where each app answers. The config itself does not hold it, see `targets.rs`.
pub(super) fn targets(sites: &[Site]) -> Targets {
    let mut targets = Targets::new();
    for site in sites {
        if let SiteTarget::App { environment_id, container, port } = &site.to {
            let address = format!("{container}.{}:{port}", network_name(environment_id));
            targets.entry(file_name(&site.host)).or_insert(address);
        }
    }
    targets
}

fn issuers(issuers: Value) -> Value {
    json!({ "automation": { "policies": [{ "issuers": issuers }] } })
}

/// Leads everybody to HTTPS who did not come through the tunnel with it. So no app ever sees a
/// request whose headers somebody else made up.
fn only_https_through(from: Ipv4Addr) -> Value {
    to_https(json!({ "not": [{
        "remote_ip": { "ranges": [from] },
        "header": { "X-Forwarded-Proto": ["https"] }
    }]}))
}

fn to_https(matching: Value) -> Value {
    json!({
        "match": [matching],
        "handle": [{
            "handler": "static_response",
            "status_code": 308,
            "headers": { "Location": ["https://{http.request.host}{http.request.uri}"] }
        }],
        "terminal": true
    })
}

fn leads_here(here: &str) -> Value {
    json!({
        "match": [{ "path": [HERE] }],
        "handle": [{ "handler": "static_response", "status_code": 200, "body": here }],
        "terminal": true
    })
}

fn nothing_here() -> Value {
    json!({ "handle": [{
        "handler": "static_response",
        "status_code": 404,
        "headers": { "Content-Type": ["text/plain; charset=utf-8"] },
        "body": "There is no site here."
    }]})
}

fn route(site: &Site, tls: &Tls) -> Result<Value> {
    check_host(&site.host)?;
    let mut handle = Vec::new();
    if !site.headers.is_empty() {
        handle.push(json!({
            "handler": "headers",
            // Deferred, so that it replaces what the app sends.
            "response": { "deferred": true, "set": headers(&site.headers)? }
        }));
    }
    handle.push(match &site.to {
        SiteTarget::App { environment_id, container, port } => {
            check_name(container)?;
            check_name(environment_id)?;
            if *port == 0 {
                return Err(Error::invalid("port", "The port cannot be 0."));
            }
            proxy(&placeholder(&site.host), tls)
        }
        SiteTarget::Dashboard => proxy(DASHBOARD, tls),
        SiteTarget::Redirect(to) => {
            check_host(to)?;
            let scheme = if matches!(tls, Tls::Off) { "http" } else { "https" };
            json!({
                "handler": "static_response",
                "status_code": 308,
                "headers": { "Location": [format!("{scheme}://{to}{{http.request.uri}}")] }
            })
        }
        SiteTarget::Page(page) => static_page(page)?,
    });
    let mut matching = json!({ "host": [site.host] });
    if let Some(path) = &site.path {
        check_path(path)?;
        let path = path.trim_end_matches('/');
        matching["path"] = json!([path, format!("{path}/*")]);
    }
    Ok(json!({ "match": [matching], "handle": handle, "terminal": true }))
}

fn proxy(dial: &str, tls: &Tls) -> Value {
    let mut proxy = json!({
        "handler": "reverse_proxy",
        "upstreams": [{ "dial": dial }],
        // Every change replaces the whole config. Without this, a change to one site would close
        // the WebSockets of all sites.
        "stream_close_delay": "1h"
    });
    if let Tls::Tunnel { .. } = tls {
        // Cloudflare passes on what a visitor wrote into some of these, so all are set here.
        proxy["headers"]["request"]["set"] = json!({
            VISITOR_ADDRESS: ["{http.vars.client_ip}"],
            "X-Forwarded-For": ["{http.vars.client_ip}"],
            "X-Forwarded-Host": ["{http.request.host}"],
            "X-Forwarded-Proto": ["https"]
        });
    }
    proxy
}

fn static_page(page: &StaticPage) -> Result<Value> {
    StatusCode::from_u16(page.status)
        .map_err(|_| Error::invalid("status", format!("{} is not a status.", page.status)))?;
    let refresh = page.refresh_seconds.map_or_else(String::new, |seconds| {
        format!("<meta http-equiv=\"refresh\" content=\"{seconds}\">")
    });
    let (title, message) = (html(&page.title), html(&page.message));
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"color-scheme\" content=\"light dark\">{refresh}<title>{title}</title>\
         <body style=\"font:16px system-ui;max-width:32rem;margin:20vh auto;padding:0 1rem\">\
         <h1>{title}</h1><p>{message}</p></body></html>"
    );
    Ok(json!({
        "handler": "static_response",
        "status_code": page.status,
        "headers": {
            "Content-Type": ["text/html; charset=utf-8"],
            "Cache-Control": ["no-store"]
        },
        "body": body
    }))
}

/// Safe inside a page. The braces are for Caddy, which fills in `{env.NAME}` and `{file.PATH}`.
fn html(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' | '{' | '}' => safe += &format!("&#{};", c as u32),
            c => safe.push(c),
        }
    }
    safe
}

fn headers(headers: &BTreeMap<String, String>) -> Result<Value> {
    let mut set = json!({});
    for (name, value) in headers {
        if HeaderName::from_bytes(name.as_bytes()).is_err() || HeaderValue::from_str(value).is_err()
        {
            return Err(Error::invalid("headers", format!("The header \"{name}\" is not valid.")));
        }
        // Caddy fills in {…} here too. It only looks at backslashes if there is a brace.
        let value = if value.contains('{') {
            value.replace('{', "\\{").replace('}', "\\}")
        } else {
            value.clone()
        };
        set[name] = json!([value]);
    }
    Ok(set)
}

fn check_host(host: &str) -> Result<()> {
    let name = host.strip_prefix("*.").unwrap_or(host);
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if name.len() <= 253 && name.split('.').all(label) {
        return Ok(());
    }
    Err(Error::invalid("host", format!("\"{host}\" is not a valid domain name.")))
}

/// Caddy gives `*` and braces a meaning here.
fn check_path(path: &str) -> Result<()> {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"/-._~".contains(&b);
    if path.starts_with('/') && path.len() > 1 && path.bytes().all(fine) {
        return Ok(());
    }
    Err(Error::invalid("path", format!("\"{path}\" is not a valid path.")))
}

/// Docker's own rule for names, without the dot that separates a container from its network.
fn check_name(name: &str) -> Result<()> {
    if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) {
        return Ok(());
    }
    Err(Error::invalid("container", format!("\"{name}\" is not a valid container name.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE_WORD: &str = "abc123";

    fn site(host: &str, to: SiteTarget) -> Site {
        Site { host: host.into(), path: None, to, headers: BTreeMap::new() }
    }

    #[test]
    fn the_dashboard_is_only_looked_up_in_podnests_own_network() {
        let sites = [site("deploy.test", SiteTarget::Dashboard)];
        let config = config(&sites, &Tls::Public { email: None }, HERE_WORD).unwrap();
        let route = &config["apps"]["http"]["servers"]["main"]["routes"][0];
        assert_eq!(route["handle"][0]["upstreams"][0]["dial"], "podnest-web.podnest:3000");
    }

    #[test]
    fn a_path_leads_only_that_part_of_a_site() {
        let made = |path: &str| {
            let site = Site { path: Some(path.into()), ..site("a.test", SiteTarget::Dashboard) };
            config(&[site], &Tls::Internal, HERE_WORD)
        };
        for path in ["/blog", "/blog/"] {
            let route = made(path).unwrap()["apps"]["http"]["servers"]["main"]["routes"][0].take();
            assert_eq!(
                route["match"][0],
                json!({ "host": ["a.test"], "path": ["/blog", "/blog/*"] })
            );
        }
        for path in ["", "/", "blog", "/a*", "/{env.HOME}"] {
            assert!(made(path).is_err(), "{path}");
        }
    }

    #[test]
    fn a_switch_does_not_change_the_config() {
        let app = |container: &str| {
            let (environment_id, container) = ("env_1".into(), container.into());
            [site("*.shop.test", SiteTarget::App { environment_id, container, port: 8080 })]
        };
        let made = |container| config(&app(container), &Tls::Off, HERE_WORD).unwrap();
        assert_eq!(made("one"), made("two"));
        let address = "two.podnest-env_1:8080".to_owned();
        assert_eq!(targets(&app("two")), Targets::from([("_.shop.test".into(), address)]));
    }

    #[test]
    fn the_admin_api_never_gets_a_port() {
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        let public = Tls::Public { email: Some("a@b.test".into()) };
        for tls in [Tls::Off, Tls::Internal, public, tunnel] {
            let config = config(&[], &tls, HERE_WORD).unwrap();
            assert_eq!(config["admin"]["listen"], "unix//run/caddy/admin.sock");
        }
    }

    #[test]
    fn names_that_caddy_or_docker_would_read_differently_are_refused() {
        for host in ["", "a b", "{env.HOME}", "a..b", "-a.test", "a.*.test", "*", "a.test:80"] {
            assert!(
                config(&[site(host, SiteTarget::Dashboard)], &Tls::Off, HERE_WORD).is_err(),
                "{host}"
            );
            let to = SiteTarget::Redirect(host.into());
            assert!(config(&[site("ok.test", to)], &Tls::Off, HERE_WORD).is_err(), "{host}");
        }
        for name in ["", "a.b", "{env.HOME}", "a:1", "unix//run/caddy/admin.sock"] {
            let app = |environment_id: &str, container: &str| SiteTarget::App {
                environment_id: environment_id.into(),
                container: container.into(),
                port: 80,
            };
            assert!(
                config(&[site("ok.test", app("env", name))], &Tls::Off, HERE_WORD).is_err(),
                "{name}"
            );
            assert!(
                config(&[site("ok.test", app(name, "app"))], &Tls::Off, HERE_WORD).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn whoever_asks_learns_that_a_name_leads_here_before_anything_else() {
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        for tls in [Tls::Off, Tls::Internal, Tls::Public { email: None }, tunnel] {
            let sites = [site("shop.test", SiteTarget::Dashboard)];
            let config = config(&sites, &tls, HERE_WORD).unwrap();
            let servers = config["apps"]["http"]["servers"].as_object().unwrap();
            let port_80 = servers.values().find(|server| server["listen"][0] == ":80").unwrap();
            let first = &port_80["routes"][0];
            assert_eq!(first["match"][0]["path"][0], "/.well-known/podnest", "{tls:?}");
            assert_eq!(first["handle"][0]["body"], HERE_WORD);
        }
    }
}
