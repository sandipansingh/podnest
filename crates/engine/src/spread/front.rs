//! Several servers behind one public address. The setting is in `podnest_actions::areas::fronts`.
//!
//! The Caddy of the front has the names of the other server's sites and brings the certificates. It
//! passes each request on, over HTTPS on port 443, to the Caddy of that server, which knows it by a
//! word. There the request goes through the site as if the visitor had come directly, with the
//! address of the visitor that the front saw.

use std::collections::{BTreeMap, HashMap};

use podnest_actions::areas::{
    fronts::{self, HANDLER, NAME},
    spread::Key,
};
use podnest_core::Result;
use podnest_db::{
    entities::servers,
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde_json::{Value, json};

use super::share::{WORD, Way, trust, word};
use crate::{
    Engine,
    routes::{Site, SiteTarget, StaticPage, static_page},
    sites,
    work::Handler,
};

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { changed(&engine, &job).await }),
    }
}

/// Stands for a visitor whose address the front does not know. The rules of a site keep these out,
/// see `site_rules::addresses`.
pub(crate) const UNKNOWN: &str = "0.0.0.0";

/// The visitor's address as the front saw it.
const VISITOR: &str = "podnest_visitor";

/// The server itself first, so that it knows the word when the front sends the first visitor.
async fn changed(engine: &Engine, job: &Job) -> Result<()> {
    let text = |name: &str| job.payload[name].as_str();
    if let Some(id) = text("server_id") {
        engine.apply_routes(id).await?;
    }
    if let Some(id) = text("before") {
        let there = servers::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
        if there.is_some() {
            engine.apply_routes(id).await?;
        }
    }
    Ok(())
}

/// The sites of the servers behind this one, by their names. Each only leads on.
pub(crate) async fn behind(engine: &Engine, server_id: &str) -> Result<BTreeMap<String, Site>> {
    let behind = fronts::behind(&engine.cx, server_id).await?;
    let mut found = BTreeMap::new();
    if behind.is_empty() {
        return Ok(found);
    }
    let rows = servers::Entity::find().filter(servers::Column::Id.is_in(behind.keys()));
    let hosts: HashMap<String, String> = rows
        .all(engine.cx.db.read())
        .await?
        .into_iter()
        .filter_map(|server| Some((server.id, server.host?)))
        .collect();
    for (id, front) in behind {
        let Some(host) = hosts.get(&id) else { continue };
        let way = Way { address: engine.servers.front(host), key: front.key };
        for site in sites::own(engine, &id).await? {
            let to = SiteTarget::Elsewhere(Box::new(way.clone()));
            let (headers, rules) = Default::default();
            let (gate, log, sleep) = (None, None, None);
            // The whole host, also if other apps answer at paths of it. That server knows which.
            let site = Site {
                host: site.host,
                path: None,
                to,
                below: Vec::new(),
                part: None,
                headers,
                gate,
                log,
                sleep,
                rules,
            };
            found.entry(site.host.clone()).or_insert(site);
        }
    }
    Ok(found)
}

/// Passes a request on to the Caddy of the server behind this one. `unknown` are the addresses that
/// hide who a visitor is.
pub(crate) fn pass_on(way: &Way, unknown: &[String]) -> Value {
    let mut steps = vec![json!({ "handler": "vars", VISITOR: "{http.vars.client_ip}" })];
    if !unknown.is_empty() {
        steps.push(json!({ "handler": "subroute", "routes": [{
            "match": [{ "client_ip": { "ranges": unknown } }],
            "handle": [{ "handler": "vars", VISITOR: UNKNOWN }]
        }]}));
    }
    steps.push(json!({
        "handler": "reverse_proxy",
        "upstreams": [{ "dial": way.address }],
        "headers": {
            "request": { "set": {
                "Host": ["{http.request.hostport}"],
                "X-Forwarded-For": [format!("{{http.vars.{VISITOR}}}")],
                WORD: [word(&way.key)]
            } },
            // What the other one says about HTTP/3 is about itself.
            "response": { "delete": ["Alt-Svc"] }
        },
        "stream_close_delay": "1h",
        "transport": {
            "protocol": "http",
            // A WebSocket needs it.
            "versions": ["1.1"],
            "dial_timeout": "5s",
            // One that is stuck still takes connections, and says nothing.
            "tls": { "server_name": NAME, "ca": trust(&way.key), "handshake_timeout": "5s" }
        }
    }));
    let away = static_page(&StaticPage {
        status: 502,
        title: "This site cannot be reached now".into(),
        message: "Its server does not answer. Try again in a minute.".into(),
        refresh_seconds: Some(10),
    });
    json!({
        "handler": "subroute",
        "routes": [{ "handle": steps }],
        "errors": { "routes": [{ "handle": [away] }] }
    })
}

/// Takes the visitor's address from the front, and only from it. Everything after this finds it in
/// `client_ip`.
pub(crate) fn believe(key: &Key) -> Value {
    json!({
        "match": [{
            "header": { WORD: [word(key)] },
            "vars_regexp": {
                "{http.request.header.X-Forwarded-For}": { "pattern": "^[0-9A-Fa-f.:]+$" }
            }
        }],
        "handle": [
            { "handler": "vars", "client_ip": "{http.request.header.X-Forwarded-For}" },
            // No app may learn the word.
            { "handler": "headers", "request": { "delete": [WORD] } }
        ]
    })
}
