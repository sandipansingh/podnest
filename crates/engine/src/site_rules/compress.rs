//! Makes texts smaller on their way to visitors.
//!
//! The size of a compressed answer can tell something about a secret in it, if somebody else
//! chooses a part of the text. For that, their page has to make the visitor's browser ask again and
//! again. New browsers say so, and those answers stay as they are.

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
    let sends = |name: &str, value: &str| json!({ "header": { name: [value] } });
    // A browser that does not say who asks counts as asked by another site.
    let own_page = json!([{ "header": { "Sec-Fetch-Site": ["same-origin", "none"] } }]);
    // A part of a file is counted in the bytes that the app has.
    let mut as_it_is = vec![sends("Range", "*")];
    if gated || rules.login.is_some() || asks_for_address(rules) {
        // The app does not see what let the visitor in.
        as_it_is.push(json!({ "not": own_page }));
    } else {
        // What a browser sends by itself, whoever asks.
        for mut proof in [sends("Cookie", "*"), sends("Authorization", "Basic *")] {
            proof["not"] = own_page.clone();
            as_it_is.push(proof);
        }
        as_it_is.push(json!({ "header": {
            "Authorization": ["*"], "Sec-Fetch-Site": ["cross-site", "same-site"]
        } }));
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
                // Every browser knows it. Each answer in progress keeps memory of its own, and level 1
                // takes the least.
                "encodings": { "gzip": { "level": 1 } },
                "match": { "headers": { "Content-Type": TEXTS } }
            }]
        }
    ]}))
}
