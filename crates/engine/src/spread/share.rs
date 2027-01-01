//! How Caddy shares the visitors of an app between its copies, on its own server and on others.
//!
//! The Caddy of the app's own server has one listener on its loopback for each server with a copy,
//! itself included, and one more for each further copy that a server has. The site sends each request to one of these. The listener of another server
//! passes it on over HTTPS to that server's Caddy, on its normal port 443. So no app opens a port
//! to the internet, and one site can lead to copies here and elsewhere in the same way.
//!
//! Each request names the container it is for, in `TO`. So a switch to another version changes one
//! file here and nothing on the other servers, and a server that missed a deploy has no such
//! container, which counts as away. Nobody gets an old version. The listener of a second copy adds
//! its number to that name.

use std::{
    collections::{BTreeMap, BTreeSet},
    iter::once,
    net::Ipv4Addr,
};

use podnest_actions::areas::{
    services::MOST_COPIES,
    spread::{Key, NAME},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::network::network_name;

/// The container that a request is for, such as `dep_1.podnest-env_1:8080`. `keep_apart` in
/// `routes/config.rs` takes everything that starts with `X-Podnest-` out of what visitors send.
pub(super) const TO: &str = "X-Podnest-To";
/// Asks only whether the copy works.
pub(super) const CHECK: &str = "X-Podnest-Check";
/// In an answer: the copy is not there, so another one should take the request.
const AWAY: &str = "X-Podnest-Copy";
/// Holds the word of the other server. Caddy keeps this header out of its logs and does not pass it
/// on to an app.
pub(super) const WORD: &str = "Proxy-Authorization";

/// While a file with the name of a container is here, it gets no new visitors. Next to the targets, see
/// `routes/targets.rs`.
pub(crate) const CLOSED: &str = "/config/podnest/closed";

/// The listener for the first copy on the app's own server. Its further copies follow, and then
/// those of the other servers, by their number.
const FIRST_PORT: u16 = 20_000;
/// A connection to another continent takes less.
const CONNECT: &str = "2s";
const CHECK_EVERY: &str = "2s";
/// A copy that is only slow stays. `least_conn` sends it less.
const SLOW: &str = "2s";
/// Longer than `CONNECT` and `SLOW`.
const CHECK_LIMIT: &str = "3s";

/// What the Caddy of one server has to know about copies.
#[derive(Clone, Debug, Default)]
pub struct Shares {
    /// The apps of this server that have copies, here or elsewhere, by the container of the live version.
    pub shared: BTreeMap<String, Shared>,
    /// The servers with these copies.
    pub ways: Vec<Way>,
    /// Set if this server has copies of apps of other servers.
    pub own: Option<WayIn>,
}

/// What the other servers may reach here.
#[derive(Clone, Debug)]
pub struct WayIn {
    pub key: Key,
    /// The IDs of the environments that have a copy here. Never empty.
    pub environments: BTreeSet<String>,
}

/// An app with copies.
#[derive(Clone, Debug)]
pub struct Shared {
    /// Where the listeners take its requests, see `address_of`. No two apps have the same.
    pub address: Ipv4Addr,
    /// The servers, by the numbers of their keys.
    pub numbers: Vec<u16>,
    /// How many can run on each of its servers, its own included.
    pub copies: u16,
    pub health_path: String,
}

/// The way to a server with copies.
#[derive(Clone, Debug)]
pub struct Way {
    /// Such as `203.0.113.7:443`.
    pub address: String,
    pub key: Key,
}

/// Caddy counts failures by the address that it asks, for all sites together. With the same address
/// for all apps, one that fails on a server would take this server away from the others too. So
/// each has its own on the loopback, which stays the same, because the counts stay with it.
pub fn address_of(service_id: &str) -> Ipv4Addr {
    let hash = Sha256::digest(service_id);
    // Not 127.0.x.x, which others use.
    Ipv4Addr::new(127, hash[0].max(1), hash[1], hash[2].clamp(1, 254))
}

/// Where the requests for one copy on one server go. There is room for 4,500 servers.
pub(super) fn port(number: u16, copy: u16) -> u16 {
    FIRST_PORT + number * MOST_COPIES + copy - 1
}

/// Holds the container that a shared app runs in, for the request log.
pub(crate) const SHARED: &str = "podnest_shared";

impl Shares {
    /// Adds the listeners, and the way in for the Caddys of other servers.
    pub(crate) fn add_to(&self, config: &mut Value) {
        let servers = &mut config["apps"]["http"]["servers"];
        if !self.shared.is_empty() {
            let own = (0, receive(ANY, &hang_up(), &hang_up()));
            let others = self.ways.iter().map(|way| (way.key.number, send(way)));
            for (number, handler) in once(own).chain(others) {
                let most = self.of(number).map(|app| app.copies).max().unwrap_or(1);
                for copy in 1..=most {
                    let handler = match (number, copy) {
                        (_, 1) => handler.clone(),
                        (0, _) => for_copy(copy, &receive(ANY, &hang_up(), &first())),
                        _ => for_copy(copy, &handler),
                    };
                    servers[format!("copies-{number}-{copy}")] =
                        self.listener(number, copy, handler);
                }
            }
        }
        if let Some(WayIn { key, environments }) = &self.own {
            let away = json!({
                "handler": "static_response", "status_code": 502, "headers": { AWAY: ["yes"] }
            });
            // Before the sites, because the request has the name of the site at the other server.
            let route = json!({
                "match": [{ "header": { WORD: [word(key)] } }],
                "handle": [receive(&networks(environments), &away, &away)],
                "terminal": true
            });
            if let Some(routes) = servers["main"]["routes"].as_array_mut() {
                routes.insert(0, route);
            }
            add_certificate(config, key);
        }
    }

    /// The apps with a copy on this server.
    fn of(&self, number: u16) -> impl Iterator<Item = &Shared> {
        self.shared.values().filter(move |app| number == 0 || app.numbers.contains(&number))
    }

    fn listener(&self, number: u16, copy: u16, handler: Value) -> Value {
        let apps = self.of(number).filter(|app| app.copies >= copy);
        // Podnest itself asks at the first one. Nothing outside of Caddy's container reaches them.
        let addresses = once(Ipv4Addr::LOCALHOST).chain(apps.map(|app| app.address));
        let addresses: BTreeSet<_> = addresses.collect();
        let listen = addresses.iter().map(|address| format!("{address}:{}", port(number, copy)));
        json!({
            "listen": listen.collect::<Vec<_>>(),
            "automatic_https": { "disable": true },
            "protocols": ["h1"],
            "routes": [{ "handle": [handler] }]
        })
    }

    /// Changes the step that leads a site to its container, if the app has copies.
    pub(crate) fn share(&self, container: &str, own: Value) -> Value {
        let Some(shared) = self.shared.get(container) else { return own };
        let to = own["upstreams"][0]["dial"].clone();
        let mut proxy = own.clone();
        proxy["upstreams"] = once(&0)
            .chain(&shared.numbers)
            .flat_map(|number| (1..=shared.copies).map(|copy| port(*number, copy)))
            .map(|port| json!({ "dial": format!("{}:{port}", shared.address) }))
            .collect();
        proxy["headers"]["request"]["set"][TO] = json!([to]);
        proxy["load_balancing"] = json!({
            "selection_policy": { "policy": "least_conn" },
            // Another copy takes a request that found nobody, unless the request may have changed
            // something already.
            "try_duration": "3s",
            "try_interval": "100ms"
        });
        proxy["health_checks"] = json!({
            "active": {
                "uri": plain(&shared.health_path),
                "interval": CHECK_EVERY,
                "timeout": CHECK_LIMIT,
                "headers": { TO: [to], CHECK: ["1"] },
                "expect_status": 204
            },
            // The first visitor who finds nobody is enough.
            "passive": { "fail_duration": "5s", "max_fails": 1 }
        });
        json!({
            "handler": "subroute",
            // The request log names the version, and not the way to it.
            "routes": [{ "handle": [{ "handler": "vars", SHARED: to }, proxy] }],
            // If all of them fail their check, visitors see what the app itself says, as they would
            // without copies.
            "errors": { "routes": [
                {
                    "match": [{ "expression": "{http.error.message} == 'no upstreams available'" }],
                    "handle": [own],
                    "terminal": true
                },
                // Any other error stays one. Without this it becomes an empty answer with 200.
                { "handle": [{
                    "handler": "error",
                    "error": "{http.error.message}",
                    "status_code": "{http.error.status_code}"
                }]}
            ]}
        })
    }
}

/// Lets other servers of Podnest recognize this one.
pub(crate) fn add_certificate(config: &mut Value, key: &Key) {
    // Others may have put theirs there. They count them from the start.
    let pem = json!({ "certificate": key.certificate, "key": key.private_key.expose() });
    let all = &mut config["apps"]["tls"]["certificates"]["load_pem"];
    match all.as_array_mut() {
        Some(all) => all.push(pem),
        None => *all = json!([pem]),
    }
}

/// Makes the name of the first copy's container that of another one, see `deploy/copies.rs`.
fn for_copy(copy: u16, handler: &Value) -> Value {
    let container = format!("{{http.regexp.to.1}}-{copy}");
    let name = json!([format!("{container}.{{http.regexp.to.2}}")]);
    json!({
        "handler": "subroute",
        "routes": [
            {
                "match": [{ "header_regexp": { TO: { "name": "to", "pattern": r"^([a-zA-Z0-9_]+)\.(.+)$" } } }],
                "handle": [{ "handler": "headers", "request": { "set": { TO: name } } }]
            },
            {
                "match": [{
                    "header": { CHECK: ["1"] },
                    "file": { "root": CLOSED, "try_files": [container] }
                }],
                "handle": [status_only(503)],
                "terminal": true
            },
            { "handle": [handler] }
        ]
    })
}

/// Leads a request for another copy to the first one. A copy that only runs while the app is busy is
/// often not there, and until the first check after a change of the config, Caddy does not know that.
fn first() -> Value {
    let name = json!(["{http.regexp.to.1}.{http.regexp.to.2}"]);
    json!({
        "handler": "subroute",
        "routes": [{ "handle": [
            { "handler": "headers", "request": { "set": { TO: name } } },
            receive(ANY, &hang_up(), &hang_up())
        ]}]
    })
}

pub(super) fn word(key: &Key) -> String {
    format!("Podnest {}", key.word.expose())
}

/// The next Caddy sees this one as the visitor, so what this one found out is passed on.
fn about_the_visitor() -> Value {
    let same = |name: &str| json!([format!("{{http.request.header.{name}}}")]);
    json!({
        "X-Forwarded-For": same("X-Forwarded-For"),
        "X-Forwarded-Host": same("X-Forwarded-Host"),
        "X-Forwarded-Proto": same("X-Forwarded-Proto")
    })
}

/// Ends without an answer. For the site, that is a copy that is not there.
fn hang_up() -> Value {
    json!({ "handler": "static_response", "abort": true })
}

/// Nobody took the connection, so the request did not arrive anywhere.
fn nobody() -> Value {
    json!([{ "expression": "{http.error.message}.startsWith('dial ')" }])
}

/// Believes only this server.
pub(super) fn trust(key: &Key) -> Value {
    // What is between the first and the last line of a PEM file is what Caddy wants here.
    let certificate: String =
        key.certificate.lines().filter(|line| !line.starts_with('-')).collect();
    json!({ "provider": "inline", "trusted_ca_certs": [certificate] })
}

/// Passes a request on to the Caddy of another server.
fn send(way: &Way) -> Value {
    let mut set = about_the_visitor();
    set[WORD] = json!([word(&way.key)]);
    set["Host"] = json!(["{http.request.host}"]);
    let proxy = json!({
        "handler": "reverse_proxy",
        "upstreams": [{ "dial": way.address }],
        "headers": { "request": { "set": set } },
        "stream_close_delay": "1h",
        "handle_response": [{
            "match": { "status_code": [502], "headers": { AWAY: ["yes"] } },
            "routes": [{ "handle": [hang_up()] }]
        }],
        "transport": {
            "protocol": "http",
            // A WebSocket needs it.
            "versions": ["1.1"],
            "dial_timeout": CONNECT,
            "tls": {
                "server_name": NAME,
                "ca": trust(&way.key)
            }
        }
    });
    json!({
        "handler": "subroute",
        "routes": [{ "handle": [proxy] }],
        "errors": { "routes": [{ "match": nobody(), "handle": [hang_up()] }] }
    })
}

/// The networks of all environments, for requests that this Caddy made itself.
const ANY: &str = "podnest-env_[a-zA-Z0-9]+";

/// Only these, because a server that was broken into knows the word too.
fn networks(environments: &BTreeSet<String>) -> String {
    let names: Vec<_> = environments.iter().map(|id| network_name(id)).collect();
    names.join("|")
}

/// Passes a request on to the container that it names, in one of these networks. `away` is the
/// answer to Caddy if it is not there, and `instead` takes the request of a visitor then.
fn receive(networks: &str, away: &Value, instead: &Value) -> Value {
    let proxy = |request: Value, transport: Value| {
        json!({
            "handler": "reverse_proxy",
            "upstreams": [{ "dial": format!("{{http.request.header.{TO}}}") }],
            "headers": { "request": request, "response": { "delete": [AWAY] } },
            "stream_close_delay": "1h",
            "transport": transport
        })
    };
    let mut check = proxy(
        json!({ "delete": ["X-Podnest-*"] }),
        json!({ "protocol": "http", "dial_timeout": CONNECT, "response_header_timeout": SLOW }),
    );
    let answer = |status: u16| json!([{ "handle": [status_only(status)] }]);
    // The same rule as for a new version: everything below 500 is a working app.
    check["handle_response"] = json!([
        { "match": { "status_code": [5] }, "routes": answer(503) },
        { "routes": answer(204) }
    ]);
    let is_check = json!([{ "header": { CHECK: ["1"] } }]);
    json!({
        "handler": "subroute",
        "routes": [
            {
                // Not Podnest's own parts or anything else that has an address.
                "match": [{ "not": [{ "header_regexp": { TO: {
                    "pattern": r"^[a-zA-Z0-9_-]+\.podnest-env_[a-zA-Z0-9]+:[0-9]+$"
                }}}]}],
                "handle": [status_only(404)],
                "terminal": true
            },
            {
                // Looks like one that is not there. After a move, the app's own server can know
                // the new environment first, and then another copy takes the request.
                "match": [{ "not": [{ "header_regexp": { TO: {
                    "pattern": format!(r"^[^.]+\.({networks}):[0-9]+$")
                }}}]}],
                "handle": [away],
                "terminal": true
            },
            { "match": is_check, "handle": [check], "terminal": true },
            { "handle": [proxy(
                json!({ "delete": ["X-Podnest-*"], "set": about_the_visitor() }),
                json!({ "protocol": "http", "dial_timeout": CONNECT }),
            )] }
        ],
        "errors": { "routes": [
            {
                "match": [{
                    "header": { CHECK: ["1"] },
                    "expression": "{http.error.message}.startsWith('dial ')"
                }],
                "handle": [away],
                "terminal": true
            },
            { "match": nobody(), "handle": [instead], "terminal": true },
            // It took the connection, but is slow.
            {
                "match": [{
                    "header": { CHECK: ["1"] },
                    "expression": "{http.error.status_code} == 504"
                }],
                "handle": [status_only(204)]
            }
        ]}
    })
}

fn status_only(status: u16) -> Value {
    json!({ "handler": "static_response", "status_code": status })
}

/// Caddy would fill in what stands in braces.
fn plain(path: &str) -> String {
    path.replace('{', "%7B").replace('}', "%7D")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_has_its_own_address_that_stays() {
        let all: BTreeSet<_> = (0..500).map(|n| address_of(&format!("svc_{n}"))).collect();
        assert_eq!(all.len(), 500);
        for address in all {
            let [first, second, .., last] = address.octets();
            assert!(first == 127 && second > 0 && (1..255).contains(&last), "{address}");
        }
        assert_eq!(address_of("svc_1"), address_of("svc_1"));
    }

    #[test]
    fn the_certificate_joins_those_of_others() {
        let key = Key {
            number: 1,
            certificate: "ours".into(),
            private_key: "our key".to_owned().into(),
            word: "word".to_owned().into(),
        };
        let own = WayIn { key, environments: ["env_1".to_owned()].into() };
        let shares = Shares { own: Some(own), ..Default::default() };
        let theirs = json!({ "certificate": "theirs", "key": "their key" });
        let ours = json!({ "certificate": "ours", "key": "our key" });
        for before in [vec![], vec![theirs]] {
            let mut config = json!({ "apps": {
                "http": { "servers": { "main": { "routes": [] } } }, "tls": {}
            }});
            if !before.is_empty() {
                config["apps"]["tls"]["certificates"] = json!({ "load_pem": before });
            }
            shares.add_to(&mut config);
            let all = [before, vec![ours.clone()]].concat();
            assert_eq!(config["apps"]["tls"]["certificates"], json!({ "load_pem": all }));
        }
    }
}
