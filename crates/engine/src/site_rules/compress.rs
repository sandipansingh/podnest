//! Makes texts smaller on their way to visitors.
//!
//! The size of a compressed answer can tell something about a secret in it, if somebody else
//! chooses a part of the text. For that, their page has to make the visitor's browser ask again and
//! again, and browsers say so. Those answers stay as they are.

use podnest_actions::areas::site_rules::Rules;
use serde_json::{Value, json};

use super::asks_for_address;

/// Not `text/event-stream`, whose parts are too short to gain anything, and nothing that people
/// save, such as `text/csv`, because the browser could no longer say how much is left.
const TEXTS: &[&str] = &[
    "text/html*",
    "text/css*",
    "text/plain*",
    "text/javascript*",
    "text/markdown*",
    "text/xml*",
    // Parts of a page, from React.
    "text/x-component*",
    "application/javascript*",
    "application/x-javascript*",
    "application/json*",
    "application/xml*",
    // Such as `application/ld+json` and `image/svg+xml`.
    "*+json*",
    "*+xml*",
    "application/wasm*",
    "font/ttf*",
    "font/otf*",
];

/// `gated` if the login gate stands in front of the site.
pub(crate) fn compress(rules: &Rules, gated: bool) -> Option<Value> {
    if !rules.compress {
        return None;
    }
    const FROM: [&str; 2] = ["cross-site", "same-site"];
    // A part of a file is counted in the bytes that the app has.
    let mut as_it_is = vec![json!({ "header": { "Range": ["*"] } })];
    if gated || rules.login.is_some() || asks_for_address(rules) {
        // The app does not see what let the visitor in.
        as_it_is.push(json!({ "header": { "Sec-Fetch-Site": FROM } }));
    } else {
        for proof in ["Cookie", "Authorization"] {
            as_it_is.push(json!({ "header": { "Sec-Fetch-Site": FROM, proof: ["*"] } }));
        }
    }
    // Caddy adds this to the mark of a version, and takes it away only from `If-None-Match`.
    let mark = json!([{ "search_regexp": "-gzip\"", "replace": "\"" }]);
    Some(json!({ "handler": "subroute", "routes": [
        { "handle": [{
            "handler": "headers",
            "request": { "replace": { "If-Match": mark, "If-Range": mark } }
        }]},
        {
            "match": [{ "not": as_it_is }],
            "handle": [{
                "handler": "encode",
                // The one that every browser knows, and that takes the least memory.
                "encodings": { "gzip": {} },
                "match": { "headers": { "Content-Type": TEXTS } }
            }]
        }
    ]}))
}
