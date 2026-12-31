//! The request log in Caddy's config.
//!
//! Caddy writes what an app was asked to its own output, next to its messages, and the reader takes
//! it from there. So only what is needed may be written: nothing of the request gets in unless
//! [`steps`] names it, and [`logging`] shortens that before it is written.

use serde_json::{Value, json};

use crate::routes::{HERE, Site};

/// The name of the log, which tells its lines from Caddy's own messages.
pub(super) const NAME: &str = "podnest_requests";
pub(super) const LOGGER: &str = "http.log.access.podnest_requests";

/// The first steps of a site whose requests are logged. `quiet` are paths of Podnest itself.
pub(crate) fn steps(service_id: &str, quiet: &str) -> Vec<Value> {
    let add = |key: &str, value: &str, early: bool| json!({ "handler": "log_append", "key": key, "value": value, "early": early });
    let mut steps = vec![json!({ "handler": "subroute", "routes": [{
        "match": [{ "path": [quiet, HERE] }],
        "handle": [{ "handler": "vars", "log_skip": true }]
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
    // Known only after the app answered.
    steps.push(add("container", "{http.reverse_proxy.upstream.host}", false));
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
                // A long part without a space or hyphen is a token rather than a word, such as in
                // the link that sets a new password.
                "path": { "filter": "multi_regexp", "operations": [
                    { "regexp": "[A-Za-z0-9_-]*[A-Za-z0-9_]{20,}[A-Za-z0-9_-]*", "value": "*" },
                    { "regexp": "[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}",
                      "value": "*" },
                    { "regexp": "(?s)^(.{0,300}).*$", "value": "${1}" }
                ] }
            }))
        });
    }
    json!({ "logs": logs })
}

fn cut(most: usize) -> Value {
    json!({ "filter": "regexp", "regexp": format!("(?s)^(.{{0,{most}}}).*$"), "value": "${1}" })
}
