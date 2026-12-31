//! A stand-in for Cloudflare's API with one account. It has the domains `shop.test` and
//! `other.test`, and remembers its tunnel and its DNS records. Its token is `hunter2`.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::any};

pub struct Account {
    server: MockServer,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    tunnel_token: String,
    token_is_gone: bool,
    /// Name and target.
    records: Vec<(String, String)>,
    has_tunnel: bool,
    /// The names of all tunnels that were ever made.
    names: Vec<String>,
    other_domain_is_gone: bool,
    is_broken: bool,
    /// Names with a certificate that a person ordered.
    certificates: Vec<String>,
    origin: Option<String>,
}

const TUNNEL: &str = "6ff42ae2-765d-4adf-8112-31c55c1551ef";
const ELSEWHERE: &str = "elsewhere.test";

impl Account {
    pub async fn start(tunnel_token: &str) -> Self {
        let server = MockServer::start().await;
        let state = State { tunnel_token: tunnel_token.to_owned(), ..Default::default() };
        let state = Arc::new(Mutex::new(state));
        let shared = state.clone();
        let answer = move |request: &Request| {
            let mut state = shared.lock().unwrap();
            let token = request.headers.get("authorization").map(|value| value.as_bytes());
            if state.token_is_gone || token != Some(b"Bearer hunter2") {
                return ResponseTemplate::new(403);
            }
            match state.answer(request) {
                Some(result) => ResponseTemplate::new(200)
                    .set_body_json(json!({ "success": true, "result": result })),
                None => ResponseTemplate::new(404),
            }
        };
        Mock::given(any()).respond_with(answer).mount(&server).await;
        Self { server, state }
    }

    pub fn address(&self) -> String {
        self.server.uri()
    }

    pub async fn requests(&self) -> usize {
        self.server.received_requests().await.unwrap().len()
    }

    /// The names that lead into the tunnel.
    pub fn hosts(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let ours = state.records.iter().filter(|(_, target)| target.starts_with(TUNNEL));
        let mut hosts: Vec<_> = ours.map(|(name, _)| name.clone()).collect();
        hosts.sort();
        hosts
    }

    /// Where the tunnel sends its visitors, if there is one.
    pub fn origin(&self) -> Option<String> {
        self.state.lock().unwrap().origin.clone()
    }

    pub fn add_foreign_record(&self, host: &str) {
        self.state.lock().unwrap().records.push((host.into(), ELSEWHERE.into()));
    }

    pub fn remove_foreign_record(&self, host: &str) {
        self.state.lock().unwrap().records.retain(|(name, to)| name != host || to != ELSEWHERE);
    }

    /// Somebody deletes the record that leads into the tunnel.
    pub fn delete_record(&self, host: &str) {
        self.state.lock().unwrap().records.retain(|(name, _)| name != host);
    }

    /// Leads a host into the tunnel by hand.
    pub fn add_record(&self, host: &str) {
        let target = format!("{TUNNEL}.cfargotunnel.com");
        self.state.lock().unwrap().records.push((host.into(), target));
    }

    /// The domain `other.test` leaves the account.
    pub fn remove_other_domain(&self) {
        self.state.lock().unwrap().other_domain_is_gone = true;
    }

    /// New tunnels cannot be set up completely.
    pub fn set_broken(&self, is_broken: bool) {
        self.state.lock().unwrap().is_broken = is_broken;
    }

    pub fn order_certificate(&self, host: &str) {
        self.state.lock().unwrap().certificates.push(host.into());
    }

    pub fn names(&self) -> Vec<String> {
        self.state.lock().unwrap().names.clone()
    }

    pub fn has_tunnel(&self) -> bool {
        self.state.lock().unwrap().has_tunnel
    }

    /// How often the list of domains was asked for.
    pub async fn domain_requests(&self) -> usize {
        let requests = self.server.received_requests().await.unwrap();
        requests.iter().filter(|request| request.url.path() == "/zones").count()
    }

    pub fn forget_token(&self) {
        self.state.lock().unwrap().token_is_gone = true;
    }
}

impl State {
    fn answer(&mut self, request: &Request) -> Option<Value> {
        let path: Vec<_> = request.url.path_segments()?.collect();
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let text = |field: &str| body[field].as_str().unwrap_or_default().to_owned();
        match (request.method.as_str(), &path[..]) {
            ("GET", ["zones"]) => {
                let zone = |id: &str, name: &str| json!({ "id": id, "name": name, "account": { "id": "acc" } });
                let mut zones = vec![zone("z1", "shop.test")];
                if !self.other_domain_is_gone {
                    zones.push(zone("z2", "other.test"));
                }
                Some(json!(zones))
            }
            ("GET", ["zones", "z1" | "z2", "dns_records"]) => {
                let (_, wanted) = request.url.query_pairs().find(|(key, _)| key == "name.exact")?;
                let found = self.records.iter().filter(|(name, _)| *name == wanted);
                Some(
                    found
                        .map(|(name, to)| {
                            json!({
                                "id": name, "type": "CNAME", "content": to, "proxied": true
                            })
                        })
                        .collect(),
                )
            }
            ("POST", ["zones", "z1" | "z2", "dns_records"]) => {
                self.records.push((text("name"), text("content")));
                Some(json!({}))
            }
            ("DELETE", ["zones", "z1" | "z2", "dns_records", id]) => {
                let id = id.replace("%2A", "*");
                self.records.retain(|(name, _)| *name != id);
                Some(json!({}))
            }
            ("GET", ["zones", "z1", "ssl", "certificate_packs"]) => Some(json!([
                { "status": "active", "hosts": ["shop.test", "*.shop.test"] },
                { "status": "active", "hosts": self.certificates },
            ])),
            ("GET", ["accounts", "acc", "cfd_tunnel"]) => Some(match self.names.last() {
                Some(name) if self.has_tunnel => json!([{ "id": TUNNEL, "name": name }]),
                _ => json!([]),
            }),
            ("POST", ["accounts", "acc", "cfd_tunnel"]) => {
                self.has_tunnel = true;
                self.names.push(text("name"));
                Some(json!({ "id": TUNNEL }))
            }
            (method, ["accounts", "acc", "cfd_tunnel", TUNNEL, rest @ ..]) if self.has_tunnel => {
                match (method, rest) {
                    ("GET", ["token"]) => return Some(json!(self.tunnel_token)),
                    ("PUT", ["configurations"]) if self.is_broken => return None,
                    ("PUT", ["configurations"]) => {
                        let origin = body.pointer("/config/ingress/0/service")?;
                        self.origin = Some(origin.as_str()?.to_owned());
                    }
                    ("DELETE", ["connections"]) => {}
                    ("DELETE", []) => (self.has_tunnel, self.origin) = (false, None),
                    _ => return None,
                }
                Some(json!({}))
            }
            _ => None,
        }
    }
}
