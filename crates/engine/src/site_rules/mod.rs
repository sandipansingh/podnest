//! What Caddy does with the rules of a service, see `podnest_actions::areas::site_rules`.
//!
//! Text that a person typed only gets into the config as a value, with its braces escaped, so it
//! can never become a setting or read one.

use podnest_actions::areas::site_rules::{MAINTENANCE, Rules, SERVER_ERRORS};
use serde_json::{Value, json};

use crate::routes::{StaticPage, literal, not_in_a_cdn, static_page};

/// Keeps out addresses that may not visit. It comes before everything else.
pub(crate) fn addresses(rules: &Rules) -> Option<Value> {
    // The visitor's own address, also behind a tunnel.
    let from = |ips: &[String]| json!({ "client_ip": { "ranges": ips } });
    let mut out = Vec::new();
    if !rules.block_ips.is_empty() {
        out.push(from(&rules.block_ips));
    }
    if !rules.allow_ips.is_empty() {
        out.push(json!({ "not": [from(&rules.allow_ips)] }));
    }
    let page = StaticPage {
        status: 403,
        title: "No access".into(),
        message: "This site is not open to your IP address.".into(),
        refresh_seconds: None,
    };
    (!out.is_empty()).then(|| {
        let routes = json!([{ "match": out, "handle": [static_page(&page)], "terminal": true }]);
        json!({ "handler": "subroute", "routes": routes })
    })
}

/// Asks for the name and password.
pub(crate) fn login(rules: &Rules) -> Vec<Value> {
    let mut steps = Vec::new();
    if let Some(login) = &rules.login {
        steps.push(json!({ "handler": "authentication", "providers": { "http_basic": {
            "hash": { "algorithm": "bcrypt" },
            "accounts": [{ "username": login.username, "password": login.hash.expose() }],
            // Without it, every single request would compute the hash.
            "hash_cache": {}
        }}}));
        // The app does not need the password.
        steps.push(json!({
            "handler": "headers", "request": { "delete": ["Authorization"] }
        }));
    }
    if rules.login.is_some() || !rules.allow_ips.is_empty() || !rules.block_ips.is_empty() {
        steps.push(not_in_a_cdn());
    }
    steps
}

/// What everybody sees instead of the app during the maintenance.
pub(crate) fn maintenance(rules: &Rules) -> Option<Value> {
    rules.maintenance.then(|| match rules.pages.get(MAINTENANCE) {
        Some(page) => html_page(page, json!(503)),
        None => static_page(&StaticPage {
            status: 503,
            title: "Maintenance".into(),
            message: "This site is being worked on and will be back soon.".into(),
            refresh_seconds: None,
        }),
    })
}

/// Shows people the own pages when the app answers with an error or does not answer. Programs
/// still get what the app says, because they could not read a page.
pub(crate) fn with_pages(rules: &Rules, app: Value) -> Value {
    // In this order the page of one error comes before the one for all.
    let pages: Vec<_> = rules.pages.iter().filter(|(name, _)| *name != MAINTENANCE).collect();
    if pages.is_empty() {
        return app;
    }
    let mut answers = Vec::new();
    let mut errors = Vec::new();
    for (name, page) in pages {
        let (status, pattern) = match name.parse::<u16>() {
            Ok(status) => (status, format!("^{status}$")),
            Err(_) if name == SERVER_ERRORS => (5, "^5".to_owned()),
            Err(_) => continue,
        };
        answers.push(json!({
            "match": { "status_code": [status] },
            "routes": [{ "handle": [html_page(page, json!("{http.reverse_proxy.status_code}"))] }]
        }));
        errors.push(json!({
            "match": [{
                "header": wants_page(),
                "vars_regexp": { "{http.error.status_code}": { "pattern": pattern } }
            }],
            "handle": [html_page(page, json!("{http.error.status_code}"))],
            "terminal": true
        }));
    }
    // Without this, an error without a page would become an empty answer that looks fine.
    errors.push(json!({ "handle": [{
        "handler": "static_response", "status_code": "{http.error.status_code}"
    }]}));
    let mut with_pages = app.clone();
    with_pages["handle_response"] = json!(answers);
    json!({
        "handler": "subroute",
        "routes": [
            { "match": [{ "header": wants_page() }], "handle": [with_pages], "terminal": true },
            { "handle": [app] }
        ],
        "errors": { "routes": errors }
    })
}

/// Browsers ask for this when a person opens a page.
fn wants_page() -> Value {
    json!({ "Accept": ["*text/html*"] })
}

fn html_page(html: &str, status: Value) -> Value {
    json!({
        "handler": "static_response",
        "status_code": status,
        "headers": {
            "Content-Type": ["text/html; charset=utf-8"],
            "Cache-Control": ["no-store"]
        },
        "body": literal(html)
    })
}
