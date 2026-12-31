//! The request log in Caddy's config.
//!
//! Caddy writes what an app was asked to its own output, next to its messages, and the reader takes
//! it from there. So only what is needed may be written: nothing of the request gets in unless
//! [`steps`] names it, and [`logging`] shortens that before it is written.

use serde_json::{Value, json};

use crate::{
    routes::{HERE, Site},
    spread::SHARED,
};

/// The name of the log, which tells its lines from Caddy's own messages.
pub(super) const NAME: &str = "podnest_requests";
pub(super) const LOGGER: &str = "http.log.access.podnest_requests";

/// The first step of a site whose requests are logged. Who does not get as far as [`steps`] is not
/// logged.
pub(crate) fn skip() -> Value {
    json!({ "handler": "vars", "log_skip": true })
}

/// What a request passes once its address may visit. `quiet` are paths of Podnest itself.
pub(crate) fn steps(service_id: &str, quiet: &str) -> Vec<Value> {
    let add = |key: &str, value: &str, early: bool| json!({ "handler": "log_append", "key": key, "value": value, "early": early });
    let mut steps = vec![json!({ "handler": "subroute", "routes": [{
        "match": [{ "not": [{ "path": [quiet, HERE] }] }],
        "handle": [{ "handler": "vars", "log_skip": false }]
    }]})];
    steps.extend(
        [
            ("service", service_id),
            ("method", "{http.request.method}"),
            ("host", "{http.request.host}"),
            ("path", "{http.request.uri.path}"),
            ("client", "{http.vars.client_ip}"),
            ("neighbor", "{http.request.remote.host}"),
            ("agent", "{http.request.header.User-Agent}"),
            ("accept", "{http.request.header.Accept}"),
            ("opens", "{http.request.header.Sec-Fetch-Dest}"),
            ("referrer", "{http.request.header.Referer}"),
            ("country", "{http.request.header.Cf-Ipcountry}"),
            // Not `request`, which is Caddy's own field and is taken out.
            ("request_id", "{http.request.uuid}"),
        ]
        .map(|(key, value)| add(key, value, true)),
    );
    // Known only after the app answered. An app on several servers is reached through an address that
    // says nothing, so its container comes first.
    let container = format!("{{http.vars.{SHARED}}}{{http.reverse_proxy.upstream.host}}");
    steps.push(add("container", &container, false));
    steps
}

/// For `logs` of the server that shows the sites. Empty if no site has a log.
pub(crate) fn server_logs(sites: &[&Site]) -> Option<Value> {
    let hosts = sites.iter().filter(|site| site.log.is_some());
    let names: serde_json::Map<_, _> =
        hosts.map(|site| (site.host.clone(), json!([NAME]))).collect();
    (!names.is_empty()).then(|| json!({ "logger_names": names, "skip_unmapped_hosts": true }))
}

/// The part `logging`. Caddy's own messages name the address that failed, with everything after
/// the `?`, such as the token of a deploy hook, so that is taken out also when no log is on.
pub(crate) fn logging(any: bool) -> Value {
    let delete = || json!({ "filter": "delete" });
    let mask = || json!({ "filter": "ip_mask", "ipv4_cidr": 24, "ipv6_cidr": 48 });
    let encoder = |fields: Value| json!({ "format": "filter", "wrap": { "format": "json" }, "fields": fields });
    let mut logs = json!({ "default": { "encoder": encoder(json!({
        "request>uri": delete(),
        "request>headers": delete(),
        "request>remote_ip": mask(),
        "request>client_ip": mask()
    })) } });
    if any {
        logs["default"]["exclude"] = json!([LOGGER]);
        logs[NAME] = json!({
            "include": [LOGGER],
            "writer": { "output": "stdout" },
            "encoder": encoder(json!({
                "request": delete(),
                "resp_headers": delete(),
                "user_id": delete(),
                "client": mask(),
                "neighbor": mask(),
                "method": cut(20),
                "host": cut(253),
                "agent": cut(300),
                "accept": cut(300),
                "opens": cut(20),
                "country": cut(2),
                // Only the site it came from, because the rest can hold a search or a token.
                "referrer": { "filter": "regexp",
                    "regexp": r"(?s)^(?:https?://([A-Za-z0-9.-]{1,253})(?:[:/?#].*)?|.*)$",
                    "value": "${1}" },
                "path": { "filter": "multi_regexp", "operations": path() }
            }))
        });
    }
    json!({ "logs": logs })
}

/// What is taken out of the path of an address, in this order. Too much rather than too little,
/// because links that reset a password or take somebody off a mailing list look like this.
fn path() -> Vec<Value> {
    const LETTER: &str = "[A-Za-z0-9_-]";
    let both = |first: &str, second: &str| format!("{first}{LETTER}*{second}");
    let (small, capital, digit) = ("[a-z]", "[A-Z]", "[0-9]");
    // Caddy's kind of expression cannot ask for a length and for letters at once. So long parts
    // first get a mark on both sides.
    let mixed = [
        format!("{small}{capital}"),
        both(&both(small, capital), digit),
        both(&both(small, digit), capital),
        both(&both(capital, small), digit),
        both(&both(capital, digit), small),
        both(&both(digit, small), capital),
        both(&both(digit, capital), small),
    ]
    .join("|");
    let steps = [
        // Nobody else may set the mark.
        ("\\x01".to_owned(), ""),
        // An e-mail address.
        ("[^/]+@[^/]+".to_owned(), "*"),
        // So long without a hyphen is a token rather than a word.
        (format!("{LETTER}*[A-Za-z0-9_]{{20,}}{LETTER}*"), "*"),
        ("[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}".to_owned(), "*"),
        // Words with hyphens stay, unless capitals, small letters and digits are mixed, as random
        // ones do.
        (format!("{LETTER}{{16,}}"), "\u{1}${0}\u{1}"),
        (format!("\\x01{LETTER}*(?:{mixed}){LETTER}*\\x01"), "*"),
        ("\\x01".to_owned(), ""),
        ("(?s)^(.{0,300}).*$".to_owned(), "${1}"),
    ];
    steps.map(|(regexp, value)| json!({ "regexp": regexp, "value": value })).to_vec()
}

fn cut(most: usize) -> Value {
    json!({ "filter": "regexp", "regexp": format!("(?s)^(.{{0,{most}}}).*$"), "value": "${1}" })
}

#[cfg(test)]
mod tests {
    use regex::Regex;

    use super::*;

    /// Rust's expressions read these the same way as Go's. The test with a real Caddy has a few of
    /// these addresses too.
    fn written(paths: impl IntoIterator<Item = String>) -> Vec<String> {
        let steps: Vec<(Regex, String)> = path()
            .iter()
            .map(|step| {
                let text = |key: &str| step[key].as_str().unwrap().to_owned();
                (Regex::new(&text("regexp")).unwrap(), text("value"))
            })
            .collect();
        let all = |path: String| {
            steps.iter().fold(path, |path, (find, value)| {
                find.replace_all(&path, value.as_str()).into_owned()
            })
        };
        paths.into_iter().map(all).collect()
    }

    fn one(path: &str) -> String {
        written([path.to_owned()]).remove(0)
    }

    #[test]
    fn words_stay_and_private_parts_go() {
        for path in [
            "/",
            "/blog/how-to-deploy-a-small-app-in-2026",
            "/blog/2026/12/31/Our-New-Office-In-Kolkata",
            "/@jane/photos",
            "/assets/index-BqX2kd9a.js",
        ] {
            assert_eq!(one(path), path);
        }
        for (path, left) in [
            ("/reset/9f8e7d6c5b4a39281706f5e4d3c2b1a0/new", "/reset/*/new"),
            ("/invite/V1StGXR8_Z5jdHi6B-myT", "/invite/*"),
            ("/o/3f0e8a52-1c5b-4b7e-9d53-0a4c1be2f7aa", "/o/*"),
            ("/unsubscribe/jane.doe@example.com/news", "/unsubscribe/*/news"),
            ("/\u{1}a\u{1}/b", "/a/b"),
        ] {
            assert_eq!(one(path), left);
        }
        assert_eq!(one(&format!("/{}", "a b".repeat(200))).len(), 300);
    }

    /// Random tokens as most programs make them, with 16 or more letters.
    #[test]
    fn random_tokens_are_not_written() {
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        const MANY: usize = 5000;
        for (long, most) in [(16, 50), (21, 15), (22, 15), (32, 2), (43, 1)] {
            let mut random = vec![0; long * MANY];
            getrandom::fill(&mut random).unwrap();
            let tokens = random.chunks(long).map(|bytes| {
                let token = bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 64)]));
                format!("/reset/{}", token.collect::<String>())
            });
            let left = written(tokens).into_iter().filter(|path| path != "/reset/*").count();
            assert!(left <= most, "{left} of {MANY} with {long} letters stay");
        }
    }
}
