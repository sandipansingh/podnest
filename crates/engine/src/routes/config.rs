//! Turns sites into Caddy's own config, described at <https://caddyserver.com/docs/json/>.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    net::Ipv4Addr,
};

use hyper::{
    StatusCode,
    header::{HeaderName, HeaderValue},
};
use podnest_actions::areas::{domains, outside_sites::refused, spread::Key};
use podnest_core::{Error, Result};
use serde_json::{Value, json};

use super::{
    Below, Certificate, Cloudflare, Site, SiteTarget, StaticPage, Tls,
    targets::{CLOSING, Targets, file_name, placeholder},
};
use crate::{
    app_sleep,
    network::network_name,
    request_logs, site_rules,
    spread::{Shares, add_certificate, front},
};

/// The dashboard's container in Podnest's own network. The network is named so that no app can
/// take its place by using the same name in another network.
pub(super) const WEB: &str = "podnest-web.podnest:3000";

/// Cloudflare writes the visitor's address here, whatever the visitor sent. But a program that runs
/// at Cloudflare can write what it likes, unless it goes through the account of the name's owner.
const VISITOR_ADDRESS: &str = "Cf-Connecting-Ip";

/// Answers with a word that is different for every server, so that `domains` can tell whether a name
/// leads here, also through a proxy. It is no secret: a name proves nothing about its owner with it.
pub(crate) const HERE: &str = "/.well-known/podnest";

/// Stands after the word where Podnest leads visitors to HTTPS. Whoever asked with HTTPS and gets
/// it came through a proxy that drops HTTPS, and would be led in a circle.
pub(crate) const PLAIN: &str = " without https";

/// What differs between the Caddys of an install.
pub(super) struct Places<'a> {
    /// Where the login gate asks.
    pub web: &'a str,
    /// What it answers to the check whether a name leads here.
    pub here: &'a str,
    /// The addresses that hide who a visitor is, see `site_rules::addresses`.
    pub unknown: &'a [String],
    pub cloudflare: Option<&'a Cloudflare>,
    /// The owner's own web servers in front of this one.
    pub proxies: &'a [String],
    /// The apps that run on several servers.
    pub shares: &'a Shares,
    /// The names that also answer without HTTPS. See `may_be_plain`.
    pub plain: &'a HashSet<String>,
    /// The containers that speak HTTP/2 without TLS, and at which port.
    pub grpc: &'a HashMap<String, u16>,
    /// The names that several containers have together, see `among_copies`.
    pub copies: &'a HashSet<String>,
    /// Set if the visitors come through another server.
    pub front: Option<&'a Key>,
    /// Those that people brought, and the one for the apps domain.
    pub certificates: &'a [Certificate],
    /// Offers HTTP/3 next to the others.
    pub http3: bool,
}

/// The answer holds the keys of the certificates, so it must never be logged.
pub(super) fn config(sites: &[Site], tls: &Tls, places: &Places) -> Result<Value> {
    let mut sites: Vec<&Site> = sites.iter().collect();
    // Whatever the database says: the sign-ins of login gates go there.
    sites.retain(|site| {
        site.part.is_none() || !site.path.as_deref().is_some_and(domains::is_podnests)
    });
    // Caddy takes the first match, so exact names come before names with a star.
    // Of one host, the longest path comes first.
    sites.sort_by_key(|site| {
        let path = site.path.as_ref().filter(|_| site.part.is_some());
        (site.host.starts_with("*."), Reverse(path.map_or(0, String::len)))
    });
    // Caddy refuses a name that is there twice.
    let mut seen = HashSet::new();
    let hosts: Vec<&str> =
        sites.iter().map(|site| &*site.host).filter(|host| seen.insert(*host)).collect();
    let parted = parted(&sites);
    let mut logs = request_logs::server_logs(&sites);
    let has_log = logs.is_some();
    let visits = app_sleep::add_logs(&sites, &mut logs);
    // All apps of a host or none. Without HTTPS, a path that is left out would show another app.
    let kept: HashSet<&str> =
        sites.iter().filter(|site| !may_be_plain(site, places)).map(|site| &*site.host).collect();
    let plain_sites: Vec<&Site> =
        sites.iter().copied().filter(|site| !kept.contains(&*site.host)).collect();
    let mut routes = sites
        .into_iter()
        .map(|site| route(site, tls, places, parted.contains(&*site.host), "https"))
        .collect::<Result<Vec<_>>>()?;
    routes.push(nothing_here());
    if let Tls::Tunnel { from } = tls {
        routes.insert(0, only_https_through(*from));
    }

    let mut first = vec![close_if_asked(), leads_here(places.here)];
    if let (Some(cloudflare), Tls::Public { .. } | Tls::Internal) = (places.cloudflare, tls) {
        first.push(believe(cloudflare));
    }
    if let Some(front) = places.front {
        first.push(front::believe(front));
    }
    let has_https = matches!(tls, Tls::Public { .. } | Tls::Internal);
    if has_https && !places.http3 {
        first.push(forget_http3(places.proxies));
    }
    routes.insert(0, for_all(first));

    let mut servers = json!({});
    let mut config = json!({
        // Without this, Caddy would open its default admin port, which apps could reach.
        "admin": { "listen": "unix//run/caddy/admin.sock" },
        "logging": app_sleep::logging(request_logs::logging(has_log), visits),
        "apps": {}
    });
    match tls {
        Tls::Off | Tls::Tunnel { .. } => {
            servers["main"] = json!({
                "listen": [":80"], "automatic_https": { "disable": true }, "routes": routes
            });
        }
        Tls::Public { .. } | Tls::Internal => {
            // Caddy would put its own way to HTTPS before the check.
            let mut automatic = json!({ "disable_redirects": true });
            // Let's Encrypt gives one for a star only to who can change the DNS, and Caddy cannot.
            // It would try for ever.
            let covered = |host: &str| places.certificates.iter().any(|own| own.facts.covers(host));
            let stars = hosts.iter().filter(|host| host.starts_with("*.") && !covered(host));
            let stars: Vec<_> = stars.collect();
            if matches!(tls, Tls::Public { .. }) && !stars.is_empty() {
                automatic["skip_certificates"] = json!(stars);
            }
            if places.front.is_some() {
                // Their names lead to the front, so this one could not get any.
                automatic["disable_certificates"] = json!(true);
            }
            servers["main"] =
                json!({ "listen": [":443"], "automatic_https": automatic, "routes": routes });
            let mut plain = plain(&hosts, &plain_sites, tls, places)?;
            if !places.proxies.is_empty()
                && let Some(routes) = plain["routes"].as_array_mut()
            {
                // Or each visit would count twice: here, and again when it comes back.
                routes.insert(0, json!({ "handle": [request_logs::skip()] }));
                routes.insert(0, came_with_https(places.proxies, &servers["main"]["routes"]));
            }
            servers["plain"] = plain;
            if !places.proxies.is_empty() {
                for server in ["main", "plain"] {
                    believe_proxies(&mut servers[server], places.proxies);
                }
            }
        }
    }
    if places.front.is_some() && has_https {
        servers["main"]["tls_connection_policies"] = json!([{}]);
    }
    if has_https && !places.http3 {
        servers["main"]["protocols"] = json!(["h1", "h2"]);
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
    // Without HTTPS here, nobody would see them. Caddy gets none itself for the names of these.
    if !places.certificates.is_empty() && matches!(tls, Tls::Public { .. } | Tls::Internal) {
        let own = |own: &Certificate| json!({ "certificate": own.chain, "key": own.key.expose() });
        let own: Vec<_> = places.certificates.iter().map(own).collect();
        config["apps"]["tls"]["certificates"] = json!({ "load_pem": own });
        // Caddy would ask an address that is written in the certificate, and whoever made it could
        // name one in the server's own network.
        config["apps"]["tls"]["disable_ocsp_stapling"] = json!(true);
    }
    // `plain` has those of the sites that it shows. The others are led to HTTPS there, and each such
    // visit would count twice.
    if let Some(logs) = logs {
        if has_https && !places.proxies.is_empty() {
            servers["plain"]["logs"] = logs.clone();
        }
        servers["main"]["logs"] = logs;
    }
    config["apps"]["http"] = json!({ "grace_period": "30s", "servers": servers });
    places.shares.add_to(&mut config);
    if let (Some(front), true) = (places.front, has_https) {
        add_certificate(&mut config, front);
    }
    Ok(config)
}

/// Whether visitors may see this site without HTTPS. Never one that asks for a sign-in or a password,
/// which others on the way could read.
fn may_be_plain(site: &Site, places: &Places) -> bool {
    matches!(site.to, SiteTarget::App { .. } | SiteTarget::Page(_))
        && site.gate.is_none()
        && site.rules.login.is_none()
        && places.plain.contains(&site.host)
}

/// The server for plain HTTP. It leads to HTTPS, apart from `shown`.
fn plain(hosts: &[&str], shown: &[&Site], tls: &Tls, places: &Places) -> Result<Value> {
    let parted = parted(shown);
    let mut first = vec![close_if_asked(), leads_here(&format!("{}{PLAIN}", places.here))];
    if let Some(cloudflare) = places.cloudflare.filter(|_| !shown.is_empty()) {
        first.push(believe(cloudflare));
    }
    let mut routes = vec![for_all(first)];
    let (stars, exact): (Vec<&Site>, Vec<&Site>) =
        shown.iter().partition(|site| site.host.starts_with("*."));
    for site in exact {
        routes.push(route(site, tls, places, parted.contains(&*site.host), "http")?);
    }
    // Before the stars, because one may cover a name of another app.
    let is_shown = |host: &str| shown.iter().any(|site| site.host == host);
    let others: Vec<_> = hosts.iter().filter(|host| !is_shown(host)).collect();
    if !others.is_empty() {
        routes.push(to_https(json!({ "host": others })));
    }
    for site in stars {
        routes.push(route(site, tls, places, parted.contains(&*site.host), "http")?);
    }
    routes.push(nothing_here());
    let mut server = json!({ "listen": [":80"], "routes": routes });
    let mut logs = request_logs::server_logs(shown);
    app_sleep::add_logs(shown, &mut logs);
    if let Some(logs) = logs {
        server["logs"] = logs;
    }
    Ok(server)
}

/// The hosts where several apps answer, each at its own path.
fn parted<'a>(sites: &[&'a Site]) -> HashSet<&'a str> {
    sites.iter().filter(|site| site.part.is_some()).map(|site| &*site.host).collect()
}

/// The name of the file for a part of a site. No host has a comma.
fn below_name(host: &str, number: usize) -> String {
    format!("{host},{number}")
}

/// The name of a site's own target. A path has no `+`, and a host has no `,`.
pub(crate) fn name_of(site: &Site) -> String {
    match (&site.part, &site.path) {
        (Some(_), Some(path)) => format!("{},{}", site.host, path.replace('/', "+")),
        _ => site.host.clone(),
    }
}

/// Where each app answers. The config itself does not hold it, see `targets.rs`.
pub(super) fn targets(sites: &[Site]) -> Targets {
    let mut targets = Targets::new();
    for site in sites {
        if let SiteTarget::App { environment_id, container, port, .. } = &site.to {
            let address = format!("{container}.{}:{port}", network_name(environment_id));
            targets.entry(file_name(&name_of(site))).or_insert(address);
            for (number, below) in site.below.iter().enumerate() {
                let Below { container, port, .. } = below;
                let address = format!("{container}.{}:{port}", network_name(environment_id));
                targets.entry(file_name(&below_name(&site.host, number))).or_insert(address);
            }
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

/// Takes the visitor's address from Cloudflare. Everything after this finds it in `client_ip`.
fn believe(cloudflare: &Cloudflare) -> Value {
    json!({
        "match": [{
            "remote_ip": { "ranges": cloudflare.from },
            "host": cloudflare.hosts,
            // The second one names the program that made the request, if it was one.
            "header": { "Cf-Worker": null },
            // Exactly one address. Of several, Caddy makes one text, which no address rule matches.
            "vars_regexp": {
                format!("{{http.request.header.{VISITOR_ADDRESS}}}"): { "pattern": "^[0-9A-Fa-f.:]+$" }
            }
        }],
        "handle": [{
            "handler": "vars",
            "client_ip": format!("{{http.request.header.{VISITOR_ADDRESS}}}")
        }]
    })
}

/// Shows the sites on port 80 to a visitor who came to a proxy with HTTPS. Leading to HTTPS once more
/// would be a circle.
fn came_with_https(proxies: &[String], routes: &Value) -> Value {
    json!({
        "match": [{
            "remote_ip": { "ranges": proxies },
            "header": { "X-Forwarded-Proto": ["https"] }
        }],
        "handle": [{ "handler": "subroute", "routes": routes }],
        "terminal": true
    })
}

/// Each proxy adds who asked it at the end of this header. What comes before that, a visitor can have
/// written, so the last address that is no proxy counts.
fn believe_proxies(server: &mut Value, proxies: &[String]) {
    server["trusted_proxies"] = json!({ "source": "static", "ranges": proxies });
    server["client_ip_headers"] = json!(["X-Forwarded-For"]);
    server["trusted_proxies_strict"] = json!(1);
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

/// What comes before every site, in one route.
fn for_all(routes: Vec<Value>) -> Value {
    json!({ "handle": [{ "handler": "subroute", "routes": routes }] })
}

/// Goes on to the other routes, but closes the connection after the answer. An upgraded one, such as
/// a WebSocket, has its own `Connection` header, and Caddy keeps it open through a change.
fn close_if_asked() -> Value {
    let not = json!([{ "header": { "Upgrade": ["*"] } }]);
    json!({
        "match": [
            { "file": { "root": "/", "try_files": [CLOSING] }, "not": not },
            // This config is the old one now, see `handover.rs`.
            { "vars": { "{http.shutting_down}": ["true"] }, "not": not }
        ],
        "handle": [{
            "handler": "headers",
            "response": { "deferred": true, "set": { "Connection": ["close"] } }
        }]
    })
}

/// Caddy offers HTTP/3 by itself, and browsers remember that for 30 days. Where only TCP gets
/// through, they would go on trying, so this tells them to forget it.
fn forget_http3(proxies: &[String]) -> Value {
    // Cloudflare speaks HTTP/3 with visitors itself, and others in front of this server can too.
    let mut not = vec![json!({ "header": { VISITOR_ADDRESS: ["*"] } })];
    if !proxies.is_empty() {
        not.push(json!({ "remote_ip": { "ranges": proxies } }));
    }
    json!({
        "match": [{ "not": not }],
        "handle": [{
            "handler": "headers",
            "response": { "deferred": true, "set": { "Alt-Svc": ["clear"] } }
        }]
    })
}

/// Makes the dashboard's fixed files smaller on their way, which are the same for everybody. The
/// answers of the API stay as they are: with a secret next to a text that somebody else wrote, the
/// compressed size would tell something about the secret.
fn compress_files() -> Value {
    json!({ "handler": "subroute", "routes": [{
        "match": [{ "path": ["/assets/*"] }],
        "handle": [{ "handler": "encode", "encodings": { "gzip": {} } }]
    }]})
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

/// `parted` says whether other apps answer at the same host. Caddy names its logs by the host.
/// `scheme` is how visitors come to it, which the app is told.
fn route(site: &Site, tls: &Tls, places: &Places, parted: bool, scheme: &str) -> Result<Value> {
    check_host(&site.host)?;
    let mut handle = Vec::new();
    // Who may not visit is not logged either, or they could fill the log.
    handle.extend((site.log.is_some() || site.sleep.is_some() || parted).then(request_logs::skip));
    // Before everything else that answers.
    handle.extend(site_rules::addresses(&site.rules, places.unknown));
    handle.extend(site_rules::bots(&site.rules));
    if let Some(service_id) = &site.log {
        check_name(service_id)?;
        handle.extend(request_logs::steps(service_id, GATE));
    }
    // So that nothing about the site shows without a sign-in.
    if let SiteTarget::Deploys = site.to {
        handle.extend(gate(BY_ADDRESS, tls, places.web));
    } else if let Some(service_id) = &site.gate {
        check_name(service_id)?;
        handle.extend(gate(service_id, tls, places.web));
    }
    handle.extend(site_rules::login(&site.rules));
    if let SiteTarget::App { .. } = site.to {
        // Before the headers, so that it sees what they make of an answer.
        handle.extend(site_rules::compress(&site.rules, site.gate.is_some()));
    }
    if !site.headers.is_empty() {
        handle.push(json!({
            "handler": "headers",
            // Deferred, so that it replaces what the app sends.
            "response": { "deferred": true, "set": headers(&site.headers)? }
        }));
    }
    if let SiteTarget::App { .. } | SiteTarget::Deploys | SiteTarget::Outside { .. } = site.to {
        handle.push(keep_apart());
    }
    if let SiteTarget::App { .. } = site.to {
        handle.push(ask_again());
    }
    if let SiteTarget::Dashboard = site.to {
        handle.push(compress_files());
    }
    let maintenance = site_rules::maintenance(&site.rules);
    if let (SiteTarget::App { .. } | SiteTarget::Page(_), None) = (&site.to, &maintenance) {
        handle.extend(site_rules::redirects(&site.rules));
    }
    // A visitor who only sees that the site is closed is none.
    if let (SiteTarget::App { .. }, Some(sleep), None) = (&site.to, &site.sleep, &maintenance) {
        check_name(&sleep.service_id)?;
        let mut wake = ask(&sleep.service_id, "asleep", tls, places.web);
        // Longer than `web` lets a request wait for the app.
        wake["transport"]["response_header_timeout"] = json!("60s");
        let wake = go_on_if_yes(wake, json!({ "handler": "vars" }));
        handle.extend(app_sleep::steps(site, sleep, wake, parted));
    }
    handle.push(match &site.to {
        SiteTarget::App { environment_id, container, port, https } => {
            check_name(container)?;
            check_name(environment_id)?;
            if *port == 0 {
                return Err(Error::invalid("port", "The port cannot be 0."));
            }
            let speak = |mut app: Value, container: &String, port, https| {
                if scheme == "http" {
                    app["headers"]["request"]["set"]["X-Forwarded-Proto"] = json!([scheme]);
                }
                with_grpc(
                    with_https(app, https),
                    !https && places.grpc.get(container) == Some(port),
                )
            };
            let app = speak(proxy(&placeholder(&name_of(site)), tls), container, port, *https);
            let with_pages = |app, container: &String, https: bool| {
                let share = |app| match places.copies.contains(container) {
                    true => among_copies(app),
                    // The ways to copies speak plain HTTP at their end.
                    false if https => app,
                    false => places.shares.share(container, app),
                };
                site_rules::with_pages(&site.rules, app, share)
            };
            let mut whole = with_pages(app, container, *https);
            if let (Some(true), Some(path)) = (site.part, &site.path) {
                check_path(path)?;
                let strip = json!({
                    "handler": "rewrite", "strip_path_prefix": path.trim_end_matches('/')
                });
                whole = json!({ "handler": "subroute", "routes": [{ "handle": [strip, whole] }] });
            }
            let mut parts: Vec<_> = site.below.iter().enumerate().collect();
            // Caddy takes the first match, so `/api/live` comes before `/api`.
            parts.sort_by_key(|(_, below)| Reverse(below.path.len()));
            let mut routes = Vec::new();
            for (number, below) in parts {
                check_name(&below.container)?;
                check_path(&below.path)?;
                let path = below.path.trim_end_matches('/');
                let strip = json!({ "handler": "rewrite", "strip_path_prefix": path });
                let mut handle: Vec<_> = below.strip.then_some(strip).into_iter().collect();
                let part = proxy(&placeholder(&below_name(&site.host, number)), tls);
                let part = speak(part, &below.container, &below.port, below.https);
                handle.push(with_pages(part, &below.container, below.https));
                routes.push(json!({
                    "match": [{ "path": [path, format!("{path}/*")] }],
                    "handle": handle,
                    "terminal": true
                }));
            }
            maintenance.unwrap_or_else(|| {
                if routes.is_empty() {
                    return whole;
                }
                routes.push(json!({ "handle": [whole] }));
                json!({ "handler": "subroute", "routes": routes })
            })
        }
        SiteTarget::Dashboard => {
            let mut dashboard = proxy(WEB, tls);
            // Only the gate may name a service, so `web` can trust the name.
            remove(&mut dashboard, SERVICE);
            dashboard
        }
        SiteTarget::Outside { address, port, https } => {
            // `outside_sites` looked closer. These are never right.
            if let Some(why) = refused(*address, *port) {
                return Err(Error::invalid("address", why));
            }
            let mut outside = proxy(&format!("{address}:{port}"), tls);
            if *https {
                // With HTTPS, Caddy would ask for the name of the address. The links and the sign-in
                // of the program are for the name that the visitor asked for.
                outside["transport"] = json!({
                    "protocol": "http",
                    "tls": {
                        "insecure_skip_verify": true,
                        "server_name": "{http.request.host}"
                    }
                });
                outside["headers"]["request"]["set"]["Host"] = json!(["{http.request.hostport}"]);
            }
            outside
        }
        SiteTarget::Deploys => {
            let deploy = proxy(&format!("{{http.vars.{DEPLOY}}}"), tls);
            let https = with_https(deploy.clone(), true);
            json!({ "handler": "subroute", "routes": [
                {
                    "match": [{ "vars": { format!("{{http.vars.{SCHEME}}}"): ["https"] } }],
                    "handle": [or_wake(https, tls, places.web)],
                    "terminal": true
                },
                { "handle": [or_wake(deploy, tls, places.web)] }
            ]})
        }
        SiteTarget::Redirect(to) => {
            check_host(to)?;
            let scheme = if matches!(tls, Tls::Off) { "http" } else { "https" };
            json!({
                "handler": "static_response",
                "status_code": 308,
                "headers": { "Location": [format!("{scheme}://{to}{{http.request.uri}}")] }
            })
        }
        SiteTarget::Page(page) => {
            StatusCode::from_u16(page.status).map_err(|_| {
                Error::invalid("status", format!("{} is not a status.", page.status))
            })?;
            maintenance.unwrap_or_else(|| static_page(page))
        }
        SiteTarget::Elsewhere(way) => front::pass_on(way, places.unknown),
    });
    let mut matching = json!({ "host": [site.host] });
    if let Some(path) = &site.path {
        check_path(path)?;
        let path = path.trim_end_matches('/');
        let mut paths = vec![path.to_owned(), format!("{path}/*")];
        // Visitors come back here from the sign-in.
        paths.extend(site.gate.is_some().then(|| GATE.to_owned()));
        matching["path"] = json!(paths);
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
    // Apps read the visitor's address from any of these, so this is the one place that sets them.
    let address = json!(["{http.vars.client_ip}"]);
    let request = &mut proxy["headers"]["request"];
    request["set"] = json!({ VISITOR_ADDRESS: address, "X-Real-Ip": address });
    request["delete"] = json!(["Forwarded", "True-Client-Ip", "X-Client-Ip"]);
    if !matches!(tls, Tls::Off) {
        // Cloudflare passes on what a visitor wrote into some of these.
        request["set"]["X-Forwarded-For"] = address;
        request["set"]["X-Forwarded-Host"] = json!(["{http.request.hostport}"]);
        request["set"]["X-Forwarded-Proto"] = json!(["https"]);
    }
    proxy
}

/// For a name that several containers have together. Caddy keeps connections open, by the name it
/// asked for, so the container with the first one would get nearly all visitors. Here it looks up
/// where they all are, and each visitor goes to the one that is least busy.
fn among_copies(mut proxy: Value) -> Value {
    // The file holds the name with its port, and the lookup wants them one by one.
    let parts = json!({
        "handler": "map",
        "source": proxy["upstreams"][0]["dial"],
        "destinations": ["{podnest_name}", "{podnest_port}"],
        "mappings": [{ "input_regexp": "^(.+):([0-9]+)$", "outputs": ["${1}", "${2}"] }]
    });
    // If nobody has the name, Caddy goes on with `upstreams` and says what it always says.
    proxy["dynamic_upstreams"] = json!({
        "source": "a",
        "name": "{podnest_name}",
        "port": "{podnest_port}",
        "versions": { "ipv4": true },
        // Docker answers from memory. It is as short as the pause below, so who found a container
        // that is just gone asks again.
        "refresh": "100ms"
    });
    proxy["load_balancing"] = json!({
        "selection_policy": { "policy": "least_conn" },
        "try_duration": "3s",
        "try_interval": "100ms"
    });
    // One that does not listen has nothing to do, so it would be chosen again and again. It is left
    // out for less time than visitors wait above, so that nobody is turned away if all were gone.
    proxy["health_checks"] = json!({ "passive": { "fail_duration": "1s", "max_fails": 1 } });
    proxy["transport"]["protocol"] = json!("http");
    // Nobody refuses a connection to the address of a container that is gone.
    proxy["transport"]["dial_timeout"] = json!("1s");
    json!({ "handler": "subroute", "routes": [{ "handle": [parts, proxy] }] })
}

/// For an app that speaks only HTTPS. Such an app mostly has a certificate that it made itself, and
/// the way to it never leaves the server.
fn with_https(mut proxy: Value, https: bool) -> Value {
    if https {
        // Some programs answer only if this is the name in the request.
        let tls = json!({ "insecure_skip_verify": true, "server_name": "{http.request.host}" });
        proxy["transport"] = json!({ "protocol": "http", "tls": tls });
        // Over HTTPS, Caddy would put the name of the container here.
        proxy["headers"]["request"]["set"]["Host"] = json!(["{http.request.hostport}"]);
    }
    proxy
}

/// For an app that speaks HTTP/2 without TLS.
fn with_grpc(mut proxy: Value, grpc: bool) -> Value {
    if grpc {
        proxy["transport"] = json!({ "protocol": "http", "versions": ["h2c"] });
    }
    proxy
}

/// Takes a header out of what visitors send.
fn remove(proxy: &mut Value, header: &str) {
    let removed = &mut proxy["headers"]["request"]["delete"];
    match removed.as_array_mut() {
        Some(removed) => removed.push(json!(header)),
        None => *removed = json!([header]),
    }
}

/// The header in which the gate tells `web` which service a visitor wants.
const SERVICE: &str = "X-Podnest-Service";
/// Stands for the service at the addresses of single deploys. `web` finds it by the address.
const BY_ADDRESS: &str = "by-address";
/// Where a request to a single deploy goes. A name of Caddy, which no visitor can set.
const DEPLOY: &str = "podnest_deploy";
/// `https` if that deploy speaks only HTTPS.
const SCHEME: &str = "podnest_scheme";

/// Asks `web` to wake up a deploy that does not answer. It sends the page for the visitor. This is
/// not in `errors` of the whole server, because Caddy then says nothing about any app that is down.
fn or_wake(deploy: Value, tls: &Tls, web: &str) -> Value {
    json!({
        "handler": "subroute",
        "routes": [{ "handle": [deploy] }],
        "errors": { "routes": [{ "handle": [ask(BY_ADDRESS, "waking", tls, web)] }] }
    })
}

/// Asks `web` about a request. It gets no part of its content.
fn ask(service_id: &str, path: &str, tls: &Tls, web: &str) -> Value {
    let mut ask = proxy(web, tls);
    ask["rewrite"] = json!({ "method": "GET", "uri": format!("/api/v1/gate/{path}") });
    // Waits while `web` restarts, such as during an update.
    ask["load_balancing"] = json!({ "try_duration": "5s", "try_interval": "100ms" });
    ask["transport"] = json!({ "protocol": "http", "response_header_timeout": "10s" });
    let request = &mut ask["headers"]["request"];
    request["set"][SERVICE] = json!([service_id]);
    request["set"]["X-Forwarded-Method"] = json!(["{http.request.method}"]);
    request["set"]["X-Forwarded-Uri"] = json!(["{http.request.uri}"]);
    // Meant for the app.
    remove(&mut ask, "Authorization");
    ask
}

/// `web` says yes with 204. Any other answer goes to the visitor.
fn go_on_if_yes(mut ask: Value, go_on: Value) -> Value {
    ask["handle_response"] = json!([{
        "match": { "status_code": [204] },
        "routes": [{ "handle": [go_on] }]
    }]);
    ask
}

/// On every site with a gate.
const GATE: &str = "/.podnest/gate";

/// Asks `web` before every request, and goes on only if it says yes. Any other answer, such as the
/// way to the sign-in, goes to the visitor. The other side is `crates/api/src/routes/auth/gate`.
fn gate(service_id: &str, tls: &Tls, web: &str) -> [Value; 3] {
    let ask = |path| ask(service_id, path, tls, web);
    let check = ask("check");
    // This step leads on to the site. At the address of a single deploy, `web` says which one.
    let mut go_on = json!({ "handler": "vars" });
    if service_id == BY_ADDRESS {
        let said = |name| format!("{{http.reverse_proxy.header.X-Podnest-{name}}}");
        let network = network_name(&said("Environment"));
        go_on[DEPLOY] = json!(format!("{}.{network}:{}", said("Deploy"), said("Port")));
        go_on[SCHEME] = json!(said("Scheme"));
    }
    [
        json!({ "handler": "subroute", "routes": [{
            "match": [{ "path": [GATE] }],
            "handle": [ask("enter?{http.request.uri.query}")],
            "terminal": true
        }]}),
        go_on_if_yes(check, go_on),
        not_in_a_cdn(),
    ]
}

/// A CDN in front of Podnest must not show a copy to people who may not see the site. Cloudflare
/// and Fastly look at a name of their own first.
pub(crate) fn not_in_a_cdn() -> Value {
    json!({
        "handler": "headers",
        "response": { "deferred": true, "set": {
            "CDN-Cache-Control": ["no-store"],
            "Cloudflare-CDN-Cache-Control": ["no-store"],
            "Surrogate-Control": ["no-store"]
        } }
    })
}

/// An app neither gets nor sets Podnest's own cookies, with or without a gate, and never gets a
/// header that looks like it came from Podnest.
fn keep_apart() -> Value {
    json!({
        "handler": "headers",
        "request": {
            "delete": ["X-Podnest-*"],
            "replace": { "Cookie": [
                { "search_regexp": r"(?i)(^|;)\s*(__(Host|Secure)-)?podnest_[^;]*", "replace": "" },
                { "search_regexp": r"^;\s*", "replace": "" }
            ]}
        },
        "response": {
            "deferred": true,
            "replace": { "Set-Cookie": [
                { "search_regexp": r"(?i)^[\s=]*(__(Host|Secure)-)?podnest_.*", "replace": "" }
            ]}
        }
    })
}

/// Without a word from the app, browsers reuse a page for a tenth of its age, and the files of an app
/// have made-up dates that are years old, see `build::source`. So they would show the old page long
/// after a deploy. Now they ask each time, and download only what changed.
fn ask_again() -> Value {
    json!({
        "handler": "headers",
        "response": {
            "deferred": true,
            // `null` stands for a header that is not there.
            "require": { "headers": {
                "Last-Modified": ["*"], "Cache-Control": null, "Expires": null
            } },
            "set": { "Cache-Control": ["no-cache"] }
        }
    })
}

pub(crate) fn static_page(page: &StaticPage) -> Value {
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
    json!({
        "handler": "static_response",
        "status_code": page.status,
        "headers": {
            "Content-Type": ["text/html; charset=utf-8"],
            "Cache-Control": ["no-store"]
        },
        "body": body
    })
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
        set[name] = json!([literal(value)]);
    }
    Ok(set)
}

/// Text that Caddy passes on as it is, instead of filling in `{env.NAME}` and `{file.PATH}`. It
/// only looks at backslashes if there is a brace that opens.
pub(crate) fn literal(text: &str) -> String {
    if text.contains('{') { text.replace('{', "\\{").replace('}', "\\}") } else { text.to_owned() }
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
    use podnest_actions::areas::site_rules::Rules;

    use super::*;

    const HERE_WORD: &str = "abc123";

    fn config(sites: &[Site], tls: &Tls) -> Result<Value> {
        config_behind(&[], sites, tls)
    }

    fn config_behind(proxies: &[String], sites: &[Site], tls: &Tls) -> Result<Value> {
        config_with(&HashSet::new(), proxies, sites, tls)
    }

    fn config_with(
        copies: &HashSet<String>,
        proxies: &[String],
        sites: &[Site],
        tls: &Tls,
    ) -> Result<Value> {
        let (shares, plain, grpc) = Default::default();
        let places = Places {
            web: WEB,
            here: HERE_WORD,
            unknown: &[],
            cloudflare: None,
            proxies,
            certificates: &[],
            shares: &shares,
            plain: &plain,
            grpc: &grpc,
            copies,
            front: None,
            http3: false,
        };
        super::config(sites, tls, &places)
    }

    fn site(host: &str, to: SiteTarget) -> Site {
        Site {
            host: host.into(),
            path: None,
            to,
            below: Vec::new(),
            part: None,
            headers: BTreeMap::new(),
            gate: None,
            log: None,
            sleep: None,
            rules: Rules::default(),
        }
    }

    #[test]
    fn the_dashboard_is_only_looked_up_in_podnests_own_network() {
        let sites = [site("deploy.test", SiteTarget::Dashboard)];
        let config = config(&sites, &Tls::Public { email: None }).unwrap();
        let route = &config["apps"]["http"]["servers"]["main"]["routes"][1];
        assert_eq!(route["handle"][1]["upstreams"][0]["dial"], "podnest-web.podnest:3000");
        let deleted = route["handle"][1]["headers"]["request"]["delete"].as_array().unwrap();
        assert!(deleted.contains(&json!(SERVICE)));
    }

    #[test]
    fn a_path_leads_only_that_part_of_a_site() {
        let made = |path: &str| {
            let site = Site { path: Some(path.into()), ..site("a.test", SiteTarget::Dashboard) };
            config(&[site], &Tls::Internal)
        };
        for path in ["/blog", "/blog/"] {
            let route = made(path).unwrap()["apps"]["http"]["servers"]["main"]["routes"][1].take();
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
    fn no_other_app_answers_at_podnests_own_path() {
        let to = || SiteTarget::App {
            environment_id: "env_1".into(),
            container: "api".into(),
            port: 80,
            https: false,
        };
        for (path, routes) in [("/api", 2), ("/.podnest", 1), ("/.Podnest", 1), ("/.PODNEST/x", 1)]
        {
            let other =
                Site { path: Some(path.into()), part: Some(true), ..site("shop.test", to()) };
            let made = config(&[site("shop.test", to()), other], &Tls::Off).unwrap();
            let all = made["apps"]["http"]["servers"]["main"]["routes"].to_string();
            assert_eq!(all.matches("shop.test\"]").count(), routes, "{path}: {all}");
        }
    }

    #[test]
    fn copies_are_looked_up_one_by_one() {
        let to = |https| SiteTarget::App {
            environment_id: "env_1".into(),
            container: "door_1".into(),
            port: 80,
            https,
        };
        let api = Below {
            path: "/api".into(),
            strip: false,
            container: "api".into(),
            port: 90,
            https: false,
        };
        let handler = |shared: &str, https| {
            let site = Site { below: vec![api.clone()], ..site("shop.test", to(https)) };
            let copies = HashSet::from([shared.to_owned()]);
            let made = config_with(&copies, &[], &[site], &Tls::Off).unwrap();
            let handle = &made["apps"]["http"]["servers"]["main"]["routes"][1]["handle"];
            let routes = handle.as_array().unwrap().last().unwrap()["routes"].clone();
            [&routes[0], &routes[1]].map(|route| route["handle"][0].clone())
        };
        for https in [false, true] {
            let [api, web] = handler("door_1", https);
            assert_eq!(api["handler"], "reverse_proxy");
            assert_eq!(api["dynamic_upstreams"], Value::Null);
            let [parts, web] = [0, 1].map(|step| &web["routes"][0]["handle"][step]);
            assert_eq!(parts["source"], web["upstreams"][0]["dial"]);
            assert_eq!(web["dynamic_upstreams"]["source"], "a");
            assert_eq!(web["transport"]["dial_timeout"], "1s");
            assert_eq!(web["transport"]["tls"] != Value::Null, https);
        }
        let [api, web] = handler("api", false);
        assert_eq!(api["routes"][0]["handle"][1]["dynamic_upstreams"]["source"], "a");
        assert_eq!(web["handler"], "reverse_proxy");
    }

    #[test]
    fn parts_of_a_site_go_to_other_containers() {
        let to = |container: &str| SiteTarget::App {
            environment_id: "env_1".into(),
            container: container.into(),
            port: 80,
            https: false,
        };
        let below = |path: &str, strip: bool, container: &str| Below {
            path: path.into(),
            strip,
            container: container.into(),
            port: 3001,
            https: false,
        };
        let parts = vec![below("/api", true, "api"), below("/api/live", false, "live")];
        let mut site = Site { below: parts, ..site("shop.test", to("front")) };
        let made = config(std::slice::from_ref(&site), &Tls::Off).unwrap();
        let handle = &made["apps"]["http"]["servers"]["main"]["routes"][1]["handle"];
        let handle = handle.as_array().unwrap().last().unwrap();
        let routes = handle["routes"].as_array().unwrap();
        assert_eq!(routes.len(), 3);
        // The longer path is asked first.
        assert_eq!(routes[0]["match"], json!([{ "path": ["/api/live", "/api/live/*"] }]));
        assert_eq!(routes[1]["match"], json!([{ "path": ["/api", "/api/*"] }]));
        let strip = json!({ "handler": "rewrite", "strip_path_prefix": "/api" });
        assert_eq!(routes[1]["handle"][0], strip);
        assert_ne!(routes[0]["handle"][0]["handler"], "rewrite");
        assert_eq!(routes[2]["match"], Value::Null);
        let file = |name: &str, address: &str| (name.to_owned(), address.to_owned());
        assert_eq!(
            targets(std::slice::from_ref(&site)),
            Targets::from([
                file("shop.test", "front.podnest-env_1:80"),
                file("shop.test,0", "api.podnest-env_1:3001"),
                file("shop.test,1", "live.podnest-env_1:3001"),
            ])
        );
        for path in ["/", "/a*", "/{env.HOME}"] {
            site.below[0].path = path.into();
            assert!(config(std::slice::from_ref(&site), &Tls::Off).is_err(), "{path}");
        }
    }

    #[test]
    fn a_switch_does_not_change_the_config() {
        let app = |container: &str| {
            let (environment_id, container) = ("env_1".into(), container.into());
            [site(
                "*.shop.test",
                SiteTarget::App { environment_id, container, port: 8080, https: false },
            )]
        };
        let made = |container| config(&app(container), &Tls::Off).unwrap();
        assert_eq!(made("one"), made("two"));
        let address = "two.podnest-env_1:8080".to_owned();
        assert_eq!(targets(&app("two")), Targets::from([("_.shop.test".into(), address)]));
    }

    #[test]
    fn through_a_tunnel_web_learns_the_visitors_address_and_only_the_gate_names_a_service() {
        let page = SiteTarget::Redirect("shop.test".into());
        let gated = Site { gate: Some("svc_1".into()), ..site("www.test", page) };
        let sites = [site("deploy.test", SiteTarget::Dashboard), gated];
        let made = config(&sites, &Tls::Tunnel { from: Ipv4Addr::LOCALHOST }).unwrap();
        let handle = |site: usize| made["apps"]["http"]["servers"]["main"]["routes"][site].clone();
        // The first routes are the check whether a name leads here, and the way to HTTPS.
        let dashboard = handle(2)["handle"][1]["headers"]["request"].clone();
        let check = handle(3)["handle"][1]["headers"]["request"].clone();
        for request in [&dashboard, &check] {
            assert_eq!(request["set"][VISITOR_ADDRESS][0], "{http.vars.client_ip}");
        }
        assert!(dashboard["delete"].as_array().unwrap().contains(&json!(SERVICE)));
        assert!(dashboard["set"][SERVICE].is_null());
        assert_eq!(check["set"][SERVICE][0], "svc_1");
    }

    #[test]
    fn a_program_outside_gets_no_cookie_of_podnest_and_is_never_the_server_itself() {
        let made = |address: &str, port, https| {
            let to = SiteTarget::Outside { address: address.parse().unwrap(), port, https };
            config(&[site("home.test", to)], &Tls::Internal)
        };
        let handle = |https| {
            let config = made("192.168.1.20", 8123, https).unwrap();
            config["apps"]["http"]["servers"]["main"]["routes"][1]["handle"].clone()
        };
        let plain = handle(false);
        assert_eq!(plain[0], keep_apart());
        assert_eq!(plain[1]["upstreams"][0]["dial"], "192.168.1.20:8123");
        assert!(plain[1]["transport"].is_null());
        assert_eq!(handle(true)[1]["transport"]["tls"]["insecure_skip_verify"], true);
        for (address, port) in [
            ("127.0.0.1", 8123),
            ("169.254.169.254", 80),
            ("10.211.0.2", 3000),
            ("192.168.1.20", 2375),
            ("192.168.1.20", 0),
        ] {
            assert!(made(address, port, false).is_err(), "{address}:{port}");
        }
    }

    #[test]
    fn a_gate_comes_first_and_names_only_a_plain_service() {
        let page = StaticPage {
            status: 503,
            title: "Waking up".into(),
            message: String::new(),
            refresh_seconds: None,
        };
        let mut site = site("shop.test", SiteTarget::Page(page));
        site.headers.insert("X-Shop".into(), "1".into());
        site.gate = Some("svc_1".into());
        let made = config(std::slice::from_ref(&site), &Tls::Off).unwrap();
        let handle = &made["apps"]["http"]["servers"]["main"]["routes"][1]["handle"];
        assert_eq!(handle[0]["routes"][0]["match"][0]["path"][0], "/.podnest/gate");
        assert_eq!(handle[1]["rewrite"]["uri"], "/api/v1/gate/check");
        assert_eq!(handle[4]["handler"], "static_response");
        site.path = Some("/blog".into());
        let made = config(std::slice::from_ref(&site), &Tls::Off).unwrap();
        let paths = &made["apps"]["http"]["servers"]["main"]["routes"][1]["match"][0]["path"];
        assert_eq!(*paths, json!(["/blog", "/blog/*", "/.podnest/gate"]));
        site.gate = Some("{env.HOME}".into());
        assert!(config(&[site], &Tls::Off).is_err());
    }

    #[test]
    fn only_a_visitor_who_gets_in_wakes_an_app() {
        let app = SiteTarget::App {
            environment_id: "env_1".into(),
            container: "one".into(),
            port: 8080,
            https: false,
        };
        let awake = site("shop.test", app);
        let made = |site: &Site| config(std::slice::from_ref(site), &Tls::Off);
        let plain = made(&awake).unwrap().to_string();
        assert!(!plain.contains("sleep") && !plain.contains("visits"));

        let sleep = |id: &str| Some(crate::routes::Sleep { service_id: id.into(), now: false });
        let mut site = Site { gate: Some("svc_1".into()), sleep: sleep("svc_1"), ..awake };
        site.rules.block_ips = vec!["203.0.113.7".into()];
        let config = made(&site).unwrap();
        // Whether it sleeps is in a file, so that falling asleep loses nobody's request.
        let asleep = Site {
            sleep: site.sleep.clone().map(|s| crate::routes::Sleep { now: true, ..s }),
            ..site.clone()
        };
        assert_eq!(made(&asleep).unwrap(), config);
        let text = config["apps"]["http"]["servers"]["main"]["routes"][1]["handle"].to_string();
        let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part} is not in {text}"));
        let order = ["203.0.113.7", "gate/check", "uptime check", "gate/asleep", "targets"];
        assert!(order.map(at).is_sorted(), "{:?}", order.map(at));
        assert!(text.contains("/config/podnest/asleep/svc_1"));
        let logs = &config["logging"]["logs"];
        assert_eq!(
            logs["podnest_visits_svc_1"]["writer"]["filename"],
            format!("{}/svc_1", crate::app_sleep::VISITS)
        );

        // The request log keeps its own file.
        site.log = Some("svc_1".into());
        let both = made(&site).unwrap();
        let names = &both["apps"]["http"]["servers"]["main"]["logs"]["logger_names"]["shop.test"];
        assert_eq!(*names, json!(["podnest_requests"]));
        // Nobody visits an app that is closed.
        site.rules.maintenance = true;
        assert!(!made(&site).unwrap().to_string().contains("gate/asleep"));
        site.rules.maintenance = false;
        for odd in ["../../x", "{env.HOME}", "a b", ""] {
            site.sleep = sleep(odd);
            assert!(made(&site).is_err(), "{odd}");
        }
    }

    #[test]
    fn only_a_site_with_a_log_is_logged_and_only_once() {
        let plain = site("a.test", SiteTarget::Dashboard);
        let off = config(std::slice::from_ref(&plain), &Tls::Internal).unwrap();
        assert!(!off.to_string().contains("log_append"));
        assert!(off["apps"]["http"]["servers"]["main"]["logs"].is_null());
        // Caddy's own messages never name what comes after the `?`.
        let own = &off["logging"]["logs"]["default"]["encoder"]["fields"];
        assert_eq!(own["request>uri"]["filter"], "delete");

        let logged = Site { log: Some("svc_1".into()), ..site("b.test", SiteTarget::Dashboard) };
        let made = config(&[plain, logged.clone()], &Tls::Internal).unwrap();
        let servers = &made["apps"]["http"]["servers"];
        let logs = json!({
            "logger_names": { "b.test": ["podnest_requests"] }, "skip_unmapped_hosts": true
        });
        assert_eq!(servers["main"]["logs"], logs);
        assert!(servers["plain"]["logs"].is_null());
        // The first one is Podnest's own answer.
        assert!(!servers["main"]["routes"][1].to_string().contains("log_append"));
        assert!(servers["main"]["routes"][2].to_string().contains("svc_1"));
        let odd = Site { log: Some("{env.HOME}".into()), ..logged };
        assert!(config(&[odd], &Tls::Off).is_err());
    }

    #[test]
    fn the_admin_api_never_gets_a_port() {
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        let public = Tls::Public { email: Some("a@b.test".into()) };
        for tls in [Tls::Off, Tls::Internal, public, tunnel] {
            let config = config(&[], &tls).unwrap();
            assert_eq!(config["admin"]["listen"], "unix//run/caddy/admin.sock");
        }
    }

    #[test]
    fn zerossl_is_asked_second_and_only_with_an_email_address() {
        let sources = |email: Option<&str>| {
            let config = config(&[], &Tls::Public { email: email.map(Into::into) }).unwrap();
            config["apps"]["tls"]["automation"]["policies"][0]["issuers"].clone()
        };
        assert_eq!(sources(None), Value::Null);
        let both = sources(Some("a@b.test"));
        assert_eq!(both[0], json!({ "module": "acme", "email": "a@b.test" }));
        assert_eq!(both[1]["ca"], "https://acme.zerossl.com/v2/DV90");
        assert_eq!(both.as_array().unwrap().len(), 2);
    }

    #[test]
    fn caddys_messages_never_name_a_whole_address_or_a_header() {
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        let public = Tls::Public { email: None };
        for tls in [Tls::Off, Tls::Internal, public, tunnel] {
            let config = config(&[], &tls).unwrap();
            let fields = &config["logging"]["logs"]["default"]["encoder"]["fields"];
            for field in ["request>uri", "request>headers"] {
                assert_eq!(fields[field]["filter"], "delete", "{field}");
            }
        }
    }

    #[test]
    fn visits_through_a_proxy_are_logged_once() {
        let proxies = ["203.0.113.0/24".to_owned()];
        let sites = [Site {
            log: Some("svc_1".into()),
            ..site(
                "shop.test",
                SiteTarget::App {
                    environment_id: "env".into(),
                    container: "app".into(),
                    port: 80,
                    https: false,
                },
            )
        }];
        let config = config_behind(&proxies, &sites, &Tls::Internal).unwrap();
        let servers = &config["apps"]["http"]["servers"];
        for name in ["main", "plain"] {
            let server = &servers[name];
            assert!(!server["logs"]["logger_names"]["shop.test"].is_null(), "{name}");
            assert_eq!(server["trusted_proxies"]["ranges"], json!(proxies), "{name}");
            assert_eq!(server["trusted_proxies_strict"], 1, "{name}");
        }
        // Everything after the first route only leads to HTTPS.
        let plain = &servers["plain"]["routes"];
        assert_eq!(plain[0]["match"][0]["remote_ip"]["ranges"], json!(proxies));
        assert_eq!(plain[0]["terminal"], true);
        assert_eq!(plain[1]["handle"][0], request_logs::skip());
        // A tunnel names the visitors in its own way.
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        let with = config_behind(&proxies, &sites, &tunnel).unwrap();
        assert_eq!(with, self::config(&sites, &tunnel).unwrap());
    }

    #[test]
    fn a_site_without_https_believes_the_proxies_too_and_keeps_its_log() {
        let to = SiteTarget::App {
            environment_id: "env".into(),
            container: "app".into(),
            port: 80,
            https: false,
        };
        let sites = [Site { log: Some("svc_1".into()), ..site("shop.test", to) }];
        let (proxies, plain) =
            (["198.51.100.7".to_owned()], HashSet::from(["shop.test".to_owned()]));
        let (shares, grpc, copies) = Default::default();
        let places = Places {
            web: WEB,
            here: HERE_WORD,
            unknown: &[],
            cloudflare: None,
            proxies: &proxies,
            certificates: &[],
            shares: &shares,
            plain: &plain,
            grpc: &grpc,
            copies: &copies,
            front: None,
            http3: false,
        };
        let config = super::config(&sites, &Tls::Internal, &places).unwrap();
        let server = &config["apps"]["http"]["servers"]["plain"];
        assert_eq!(server["trusted_proxies"]["ranges"], json!(proxies));
        assert!(!server["logs"]["logger_names"]["shop.test"].is_null());
        // First what came to the proxy with HTTPS, then the site itself, which says HTTP.
        let routes = server["routes"].as_array().unwrap();
        assert_eq!(routes[0]["match"][0]["remote_ip"]["ranges"], json!(proxies));
        let shown = routes.iter().find(|route| route["match"][0]["host"][0] == "shop.test");
        let app = shown.unwrap()["handle"].as_array().unwrap().last().unwrap();
        assert_eq!(app["headers"]["request"]["set"]["X-Forwarded-Proto"][0], "http");
    }

    #[test]
    fn names_that_caddy_or_docker_would_read_differently_are_refused() {
        for host in ["", "a b", "{env.HOME}", "a..b", "-a.test", "a.*.test", "*", "a.test:80"] {
            assert!(config(&[site(host, SiteTarget::Dashboard)], &Tls::Off).is_err(), "{host}");
            let to = SiteTarget::Redirect(host.into());
            assert!(config(&[site("ok.test", to)], &Tls::Off).is_err(), "{host}");
        }
        for name in ["", "a.b", "{env.HOME}", "a:1", "unix//run/caddy/admin.sock"] {
            let app = |environment_id: &str, container: &str| SiteTarget::App {
                environment_id: environment_id.into(),
                container: container.into(),
                port: 80,
                https: false,
            };
            assert!(config(&[site("ok.test", app("env", name))], &Tls::Off).is_err(), "{name}");
            assert!(config(&[site("ok.test", app(name, "app"))], &Tls::Off).is_err(), "{name}");
        }
    }

    #[test]
    fn whoever_asks_learns_that_a_name_leads_here_before_anything_else() {
        let tunnel = Tls::Tunnel { from: Ipv4Addr::LOCALHOST };
        for tls in [Tls::Off, Tls::Internal, Tls::Public { email: None }, tunnel] {
            let sites = [site("shop.test", SiteTarget::Dashboard)];
            let config = config(&sites, &tls).unwrap();
            let servers = config["apps"]["http"]["servers"].as_object().unwrap();
            assert!(servers.values().any(|server| server["listen"][0] == ":80"));
            for (name, server) in servers {
                // After the route that may close the connection, which leads on.
                let first = &server["routes"][0]["handle"][0]["routes"][1];
                assert_eq!(first["match"][0]["path"][0], "/.well-known/podnest", "{tls:?}");
                let mark = if name == "plain" { PLAIN } else { "" };
                assert_eq!(first["handle"][0]["body"], format!("{HERE_WORD}{mark}"));
            }
        }
    }
}
