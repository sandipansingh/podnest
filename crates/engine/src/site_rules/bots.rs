//! Keeps out programs by the name they give, and by paths that no visitor asks for.

use podnest_actions::areas::site_rules::Rules;
use serde_json::{Value, json};

use super::exactly;
use crate::routes::{StaticPage, static_page};

/// Those that collect pages to train AI, as their makers name them. Not the ones that search or
/// that a person sends, such as `ChatGPT-User`: those bring visitors.
const FOR_AI: &[&str] = &[
    "GPTBot",
    "ClaudeBot",
    // The names of Anthropic's older ones.
    "Claude-Web",
    "anthropic-ai",
    "CCBot",
    "Bytespider",
    "meta-externalagent",
    "FacebookBot",
    "Amazonbot",
    "Google-CloudVertexBot",
    "cohere-training-data-crawler",
    "Diffbot",
    "omgili",
    "PanguBot",
    "Timpibot",
    "AI2Bot",
];

/// Files that hold secrets and are never meant for visitors, at the top or one folder below, and
/// holes of other programs. A path that some app could answer, such as `/wp-login.php`, is not here.
const PROBES: &str = r"(?i)^(?:/[^/]+)?/(?:\.env(?:[._~-][^/]*)?|\.(?:git|svn|hg|aws|ssh|docker|kube)/.*|\.ht(?:access|passwd)|\.npmrc|\.bash_history|\.DS_Store|wp-config\.php[^/]*|id_rsa)$|/eval-stdin\.php$|^/(?:cgi-bin/luci|boaform|HNAP1|_ignition/execute-solution)(?:/.*)?$";

/// The longest real ones have some 500 signs. A longer one makes the comparison slow, and Caddy works
/// for all sites. It is made of all the lines that the visitor sent under this name.
fn too_long() -> Value {
    json!({ "vars_regexp": { "{http.request.header.User-Agent}": { "pattern": "(?s)^.{1000}" } } })
}

/// Comes right after the rules for addresses, before the log and the app.
pub(crate) fn bots(rules: &Rules) -> Option<Value> {
    let bots = &rules.bots;
    let agent = |mut names: Vec<String>| {
        // Names that start with the same letters become one path through the pattern, but only if
        // they stand next to each other.
        names.sort_by_key(|name| name.to_ascii_lowercase());
        let names: Vec<_> = names.iter().map(|name| exactly(name)).collect();
        let pattern = format!("(?i)(?:{})", names.join("|"));
        json!({ "header_regexp": { "User-Agent": { "pattern": pattern } } })
    };
    let mut out = Vec::new();
    if bots.ai || !bots.names.is_empty() {
        out.push(too_long());
    }
    if bots.ai {
        let mut known = agent(FOR_AI.iter().map(|&name| name.to_owned()).collect());
        // So that they can read what the site says to them.
        known["not"] = json!([{ "path": ["/robots.txt"] }]);
        out.push(known);
    }
    if bots.probes {
        out.push(json!({ "path_regexp": { "pattern": PROBES } }));
    }
    if !bots.names.is_empty() {
        out.push(agent(bots.names.clone()));
    }
    if !bots.paths.is_empty() {
        let paths = bots.paths.iter().flat_map(|path| [path.clone(), format!("{path}/*")]);
        out.push(json!({ "path": paths.collect::<Vec<_>>() }));
    }
    if out.is_empty() {
        return None;
    }
    let page = StaticPage {
        status: 403,
        title: "No access".into(),
        message: "This is not open to you.".into(),
        refresh_seconds: None,
    };
    let routes = json!([{ "match": out, "handle": [static_page(&page)], "terminal": true }]);
    Some(json!({ "handler": "subroute", "routes": routes }))
}
