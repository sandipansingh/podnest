//! What Caddy does with the rules of a service, see `podnest_actions::areas::site_rules`.
//!
//! Text that a person typed only gets into the config as a value, with its braces escaped, so it
//! can never become a setting or read one.

mod bots;
pub(crate) mod certificates;
mod compress;

use podnest_actions::areas::site_rules::{MAINTENANCE, Redirect, Rules, SERVER_ERRORS};
use serde_json::{Value, json};

pub(crate) use bots::bots;
pub(crate) use compress::compress;

use crate::routes::{StaticPage, literal, not_in_a_cdn, static_page};

/// Whether visitors are told apart by their address.
pub(crate) fn asks_for_address(rules: &Rules) -> bool {
    !rules.allow_ips.is_empty() || !rules.block_ips.is_empty()
}

/// Keeps out addresses that may not visit. It comes before everything else.
///
/// Caddy's network has only IPv4, so Docker passes on whoever comes by IPv6 with the address of
/// its own gateway. Nobody knows who they are, so they stay out: `unknown` holds the gateways.
pub(crate) fn addresses(rules: &Rules, unknown: &[String]) -> Option<Value> {
    if !asks_for_address(rules) {
        return None;
    }
    // The visitor's own address, also behind a tunnel.
    let from = |ips: &[String]| json!({ "client_ip": { "ranges": ips } });
    let mut out = Vec::new();
    let blocked: Vec<_> = rules.block_ips.iter().chain(unknown).cloned().collect();
    if !blocked.is_empty() {
        out.push(from(&blocked));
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
    if let Some(open) = &rules.open_paths {
        // As the visitor sent it, so that nobody reads it in another way than this.
        let open = json!({ "vars_regexp": { "{http.request.uri}": { "pattern": open } } });
        for case in &mut out {
            match case["not"].as_array_mut() {
                Some(not) => not.push(open.clone()),
                None => case["not"] = json!([open]),
            }
        }
    }
    let routes = json!([{ "match": out, "handle": [static_page(&page)], "terminal": true }]);
    Some(json!({ "handler": "subroute", "routes": routes }))
}

/// Asks for the name and password.
pub(crate) fn login(rules: &Rules) -> Vec<Value> {
    let mut steps = Vec::new();
    if let Some(login) = &rules.login {
        steps.extend(right_name(&login.username));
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
    if rules.login.is_some() || asks_for_address(rules) {
        steps.push(not_in_a_cdn());
    }
    steps
}

/// Refuses other names right away. For a name it does not know, Caddy's `authentication` compares
/// the password with a hash of its own that is far slower than ours. That would show which name is
/// right, and a few such requests could keep the whole server busy.
fn right_name(name: &str) -> [Value; 2] {
    let pattern =
        format!("^(?i:basic) {}[A-Za-z0-9+/]*={{0,2}}$", starts_with(&format!("{name}:")));
    [
        // One value, as somebody could send a wrong name first and the right one after it.
        json!({ "handler": "headers", "request": { "set": {
            "Authorization": ["{http.request.header.Authorization}"]
        }}}),
        json!({ "handler": "subroute", "routes": [{
            "match": [{ "not": [{ "header_regexp": { "Authorization": { "pattern": pattern }}}]}],
            "handle": [{
                "handler": "static_response",
                "status_code": 401,
                "headers": { "WWW-Authenticate": ["Basic realm=\"restricted\""] }
            }],
            "terminal": true
        }]}),
    ]
}

/// A pattern for the base64 form of every text that starts with this one. Each character of it
/// holds 6 bits, so the last one may be shared with what comes after.
fn starts_with(text: &str) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let class = |letters: &[u8]| -> String {
        let letters: String = letters.iter().map(|&letter| char::from(letter)).collect();
        format!("[{letters}]")
    };
    let bytes = text.as_bytes();
    let mut pattern = String::new();
    for part in bytes.chunks(3) {
        let bits = part.iter().fold(0, |bits, byte| bits << 8 | usize::from(*byte));
        let known = part.len() * 8;
        for at in 0..known.div_ceil(6) {
            let end = (at + 1) * 6;
            pattern += &if end <= known {
                let letter = bits >> (known - end) & 63;
                class(&LETTERS[letter..=letter])
            } else {
                let open = end - known;
                let first = bits << open & 63;
                class(&LETTERS[first..first + (1 << open)])
            };
        }
    }
    pattern
}

/// Leads the visitors of some paths to other places. The first that fits answers.
pub(crate) fn redirects(rules: &Rules) -> Option<Value> {
    let routes: Vec<_> = rules.redirects.iter().map(redirect).collect();
    (!routes.is_empty()).then(|| json!({ "handler": "subroute", "routes": routes }))
}

/// It reads the address as the visitor sent it. In Caddy's own form of the path, a `%2F` or `%3F`
/// in the rest would become a sign with a meaning.
fn redirect(redirect: &Redirect) -> Value {
    let Redirect { from, to, permanent } = redirect;
    // Slashes at the start of the rest are left out. Behind a `/` they would name another site.
    let (start, rest) = match from.strip_suffix("/*") {
        Some(start) => (start, r"(?:/[/\\]*([^?]*))?"),
        None => (from.trim_end_matches('/'), "/?()"),
    };
    let pattern = format!(r"^{}{rest}(\?.*)?$", exactly(start));

    let (before, part) = match to.split_once('#') {
        Some((before, part)) => (before, format!("#{part}")),
        None => (to.as_str(), String::new()),
    };
    let query = if before.contains('?') { "" } else { "{http.regexp.to.2}" };
    let before = match before.strip_suffix("/*") {
        Some(before) => format!("{}/{{http.regexp.to.1}}", literal(before)),
        None => literal(before),
    };
    json!({
        "match": [{ "vars_regexp": { "{http.request.uri}": { "name": "to", "pattern": pattern } } }],
        "handle": [{
            "handler": "static_response",
            // Both keep the method, so a form does not lose what a person wrote.
            "status_code": if *permanent { 308 } else { 307 },
            "headers": { "Location": [format!("{before}{query}{}", literal(&part))] }
        }],
        "terminal": true
    })
}

/// A pattern for this ASCII text, such as a path. Other programs may write an `%C3` in small letters.
fn exactly(path: &str) -> String {
    let mut pattern = String::new();
    let mut escape = 0;
    for letter in path.chars() {
        escape = if letter == '%' { 3 } else { escape };
        if escape > 0 && letter.is_ascii_alphabetic() {
            pattern += &format!("(?i:{letter})");
        } else {
            pattern.extend((!letter.is_ascii_alphanumeric()).then_some('\\'));
            pattern.push(letter);
        }
        escape = u8::saturating_sub(escape, 1);
    }
    pattern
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
pub(crate) fn with_pages(rules: &Rules, app: Value, share: impl Fn(Value) -> Value) -> Value {
    // In this order the page of one error comes before the one for all.
    let pages: Vec<_> = rules.pages.iter().filter(|(name, _)| *name != MAINTENANCE).collect();
    if pages.is_empty() {
        return share(app);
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
            { "match": [{ "header": wants_page() }], "handle": [share(with_pages)], "terminal": true },
            { "handle": [share(app)] }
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

#[cfg(test)]
mod tests {
    use base64::{Engine, prelude::BASE64_STANDARD};

    use super::starts_with;

    /// Reads the pattern, which is one class for each character.
    fn fits(name: &str, sent: &str) -> bool {
        let pattern = starts_with(&format!("{name}:"));
        let classes: Vec<&str> = pattern.split_terminator(']').collect();
        let sent = BASE64_STANDARD.encode(sent);
        sent.len() >= classes.len()
            && classes.iter().zip(sent.chars()).all(|(class, letter)| class[1..].contains(letter))
    }

    #[test]
    fn only_the_right_name_reaches_the_slow_part() {
        for name in ["a", "ab", "abc", "guest", "guest-1", "~?>", "a+/="] {
            for password in ["", "x", "xy", "correct horse", "~~~~", "\u{ff}\u{10ffff}", ":::"] {
                assert!(fits(name, &format!("{name}:{password}")), "{name} {password}");
                for other in ["b", "ac", "guests", "guest-2", "Guest", ""] {
                    assert!(!fits(name, &format!("{other}:{password}")), "{name} {other}");
                }
            }
        }
    }
}
