//! Sets a tunnel up in a person's Cloudflare account, through its API v4:
//! <https://developers.cloudflare.com/api/>

use std::time::Duration;

use podnest_core::{Error, OrInternal, Result, Secret};
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

const API: &str = "https://api.cloudflare.com/client/v4";

/// One person's account, opened with an API token. It asks for the domains only once, so make a new
/// one for each look.
pub struct Cloudflare {
    client: Client,
    api: Url,
    token: Secret,
    zones: OnceCell<Vec<Zone>>,
}

/// What Podnest keeps about a tunnel it made.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewTunnel {
    pub account_id: String,
    pub id: String,
    /// For `Tunnel::switch_on`.
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub token: Secret,
}

impl NewTunnel {
    /// Where the DNS records of its sites lead.
    pub(super) fn address(&self) -> String {
        format!("{}.cfargotunnel.com", self.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointed {
    /// Cloudflare's free certificate covers a domain and the names one level below it. For
    /// `*.apps.example.com`, a person has to order another one there, or browsers show an error.
    /// Podnest sees the new one only if the token may also read "SSL and Certificates".
    pub has_certificate: bool,
}

#[derive(Deserialize)]
struct Answer<T> {
    result: T,
    result_info: Option<Pages>,
}

#[derive(Deserialize)]
struct Pages {
    #[serde(default)]
    total_pages: u32,
}

#[derive(Deserialize)]
struct Zone {
    id: String,
    name: String,
    account: Id,
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
struct Named {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Certificate {
    status: String,
    #[serde(default)]
    hosts: Vec<String>,
}

#[derive(Deserialize)]
struct Record {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    content: String,
    #[serde(default)]
    proxied: bool,
}

impl Cloudflare {
    pub fn new(token: Secret) -> Result<Self> {
        Self::at(API, token)
    }

    pub(super) fn at(api: &str, token: Secret) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            // Following one could hand the token to somebody else.
            .redirect(Policy::none())
            .build()
            .internal()?;
        Ok(Self { client, api: Url::parse(api).internal()?, token, zones: OnceCell::new() })
    }

    /// The account with the first of these domains that the token can change.
    pub async fn account_of(&self, hosts: &[String]) -> Result<String> {
        for host in hosts {
            if let Some(zone) = self.zone(host).await? {
                return Ok(zone.account.id.clone());
            }
        }
        Err(match hosts.first() {
            Some(host) => outside(host),
            None => Error::conflict("The tunnel needs a domain, and this install has none yet."),
        })
    }

    /// Makes a tunnel that sends all visitors to `origin`. One with the same name is used again, so
    /// trying again after an error leaves no second one.
    pub async fn create(&self, name: &str, account_id: &str, origin: &str) -> Result<NewTunnel> {
        let id = match self.find(name, account_id).await? {
            Some(id) => id,
            None => {
                let new = json!({ "name": name, "config_src": "cloudflare" });
                let tunnels = ["accounts", account_id, "cfd_tunnel"];
                self.ask::<Id>(self.request(Method::POST, &tunnels)?.json(&new)).await?.id
            }
        };
        let account_id = account_id.to_owned();
        let part = |last| ["accounts", &account_id, "cfd_tunnel", &id, last];
        let config = json!({ "config": { "ingress": [{ "service": origin }] } });
        let put = self.request(Method::PUT, &part("configurations"))?.json(&config);
        self.ask::<Value>(put).await?;
        let token: String = self.ask(self.request(Method::GET, &part("token"))?).await?;
        Ok(NewTunnel { token: token.into(), account_id, id })
    }

    /// The ID of the tunnel with this name.
    pub async fn find(&self, name: &str, account_id: &str) -> Result<Option<String>> {
        let request = self.request(Method::GET, &["accounts", account_id, "cfd_tunnel"])?;
        let search = [("name", name), ("is_deleted", "false")];
        let found: Vec<Named> = self.ask(request.query(&search)).await?;
        // The search also finds names that only contain this one.
        Ok(found.into_iter().find(|tunnel| tunnel.name == name).map(|tunnel| tunnel.id))
    }

    /// Leads visitors of a host, such as `shop.com` or `*.apps.example.com`, into the tunnel. A
    /// record that leads somewhere else is never changed, because a site may depend on it.
    pub async fn point(&self, tunnel: &NewTunnel, host: &str) -> Result<Pointed> {
        let zone = self.zone(host).await?.ok_or_else(|| outside(host))?;
        let mut old = None;
        for record in self.records(zone, host).await? {
            if record.kind == "CNAME" && record.content == tunnel.address() {
                old = Some(record);
            } else {
                return Err(Error::conflict(format!(
                    "{host} already leads to {} at Cloudflare. Remove that DNS record there if \
                     Podnest should serve this address.",
                    record.content
                )));
            }
        }
        let body = json!({
            "type": "CNAME",
            "name": host,
            "content": tunnel.address(),
            // Tunnels only work through Cloudflare's proxy.
            "proxied": true,
            // Automatic.
            "ttl": 1,
            "comment": "Made by Podnest",
        });
        let request = match old {
            Some(record) if record.proxied => {
                return Ok(Pointed { has_certificate: self.has_certificate(zone, host).await });
            }
            Some(record) => {
                self.request(Method::PATCH, &["zones", &zone.id, "dns_records", &record.id])?
            }
            None => self.request(Method::POST, &["zones", &zone.id, "dns_records"])?,
        };
        self.ask::<Value>(request.json(&body)).await?;
        Ok(Pointed { has_certificate: self.has_certificate(zone, host).await })
    }

    /// Whether visitors of this host come through the tunnel, whoever made the record.
    pub async fn leads_into(&self, tunnel: &NewTunnel, host: &str) -> Result<bool> {
        let Some(zone) = self.zone(host).await? else { return Ok(false) };
        let records = self.records(zone, host).await?;
        Ok(records.iter().any(|record| record.content == tunnel.address() && record.proxied))
    }

    /// Takes the record away again, if it still leads into this tunnel. If the domain has left the
    /// account, there is nothing that this token could remove.
    pub async fn unpoint(&self, tunnel: &NewTunnel, host: &str) -> Result<()> {
        let Some(zone) = self.zone(host).await? else {
            tracing::warn!("the domain of {host} is no longer in the Cloudflare account");
            return Ok(());
        };
        for record in self.records(zone, host).await? {
            if record.kind == "CNAME" && record.content == tunnel.address() {
                let place = ["zones", &zone.id, "dns_records", &record.id];
                self.delete(&place).await?;
            }
        }
        Ok(())
    }

    /// Deletes the tunnel. Switch it off on the server first. It is fine if it is gone already.
    pub async fn remove(&self, tunnel: &NewTunnel) -> Result<()> {
        let place = ["accounts", &tunnel.account_id, "cfd_tunnel", &tunnel.id];
        // Cloudflare does not delete a tunnel that it believes to be connected.
        self.delete(&[&place[..], &["connections"]].concat()).await?;
        self.delete(&place).await
    }

    /// The domain in the account that a host belongs to.
    async fn zone(&self, host: &str) -> Result<Option<&Zone>> {
        let zones = self.zones.get_or_try_init(|| self.load_zones()).await?;
        let belongs = |zone: &&Zone| {
            let rest = host.strip_suffix(&zone.name);
            rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        Ok(zones.iter().filter(belongs).max_by_key(|zone| zone.name.len()))
    }

    async fn load_zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        for page in 1.. {
            let page_text = page.to_string();
            let query = [("page", page_text.as_str()), ("per_page", "50")];
            let answer: Answer<Vec<Zone>> =
                self.send(self.request(Method::GET, &["zones"])?.query(&query)).await?;
            zones.extend(answer.result);
            if answer.result_info.is_none_or(|info| page >= info.total_pages) {
                break;
            }
        }
        Ok(zones)
    }

    async fn has_certificate(&self, zone: &Zone, host: &str) -> bool {
        let below = host.strip_suffix(&zone.name).unwrap_or_default().trim_end_matches('.');
        if !below.contains('.') {
            return true;
        }
        let wildcard = host.split_once('.').map(|(_, parent)| format!("*.{parent}"));
        let covers = |name: &String| name == host || Some(name) == wildcard.as_ref();
        let ordered = async {
            let place = ["zones", &zone.id, "ssl", "certificate_packs"];
            let request = self.request(Method::GET, &place)?.query(&[("per_page", "50")]);
            self.ask::<Vec<Certificate>>(request).await
        };
        // Most tokens may not read certificates. Then the person gets to see the warning.
        ordered.await.is_ok_and(|ordered| {
            ordered.iter().any(|one| one.status == "active" && one.hosts.iter().any(covers))
        })
    }

    /// The records that decide where visitors of a host go.
    async fn records(&self, zone: &Zone, host: &str) -> Result<Vec<Record>> {
        let request = self
            .request(Method::GET, &["zones", &zone.id, "dns_records"])?
            .query(&[("name.exact", host), ("per_page", "1000")]);
        let mut records: Vec<Record> = self.ask(request).await?;
        records.retain(|record| ["A", "AAAA", "CNAME"].contains(&record.kind.as_str()));
        Ok(records)
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let mut url = self.api.clone();
        url.path_segments_mut()
            .map_err(|()| Error::invalid("url", "This address cannot have a path."))?
            .pop_if_empty()
            .extend(path);
        Ok(self.client.request(method, url).bearer_auth(self.token.expose()))
    }

    async fn delete(&self, path: &[&str]) -> Result<()> {
        match self.ask::<Value>(self.request(Method::DELETE, path)?).await {
            Ok(_) | Err(Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn ask<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        Ok(self.send::<Answer<T>>(request).await?.result)
    }

    async fn send<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let answer = request
            .send()
            .await
            .map_err(|_| Error::conflict("Cloudflare could not be reached. Try again later."))?;
        let status = answer.status();
        let body = answer
            .bytes()
            .await
            .map_err(|_| Error::conflict("Cloudflare's answer was cut off. Try again later."))?;
        if status.is_success() {
            // The error of serde can quote the answer, which may hold a token.
            return serde_json::from_slice(&body).map_err(|_| {
                Error::conflict("Cloudflare gave an answer that Podnest does not understand.")
            });
        }
        let reason = serde_json::from_slice::<Value>(&body).ok();
        let reason = reason.as_ref().and_then(|body| body.pointer("/errors/0/message")?.as_str());
        Err(match (status, reason) {
            // 400 is what Cloudflare says to a token with a typing mistake.
            (StatusCode::BAD_REQUEST, None)
            | (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => Error::invalid(
                "api_token",
                "Cloudflare refused this token. It needs these permissions: Account, Cloudflare \
                 Tunnel: Edit. Zone, Zone: Read. Zone, DNS: Edit.",
            ),
            (StatusCode::NOT_FOUND, _) => Error::not_found("item at Cloudflare"),
            (_, Some(reason)) => {
                let reason: String =
                    reason.replace(self.token.expose(), "***").chars().take(300).collect();
                Error::conflict(format!("Cloudflare answered: {reason}"))
            }
            (status, None) => {
                Error::conflict(format!("Cloudflare answered with the error {}.", status.as_u16()))
            }
        })
    }
}

fn outside(host: &str) -> Error {
    Error::invalid(
        "domain",
        format!(
            "This Cloudflare token cannot change the domain of {host}. Add the domain to your \
             Cloudflare account, or allow the token to use it."
        ),
    )
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const TUNNEL: &str = "6ff42ae2-765d-4adf-8112-31c55c1551ef";

    fn answer(result: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "success": true, "errors": [], "messages": [], "result": result,
            "result_info": { "page": 1, "total_pages": 1 },
        }))
    }

    async fn on(server: &MockServer, name: &str, place: &str, result: Value) {
        Mock::given(method(name))
            .and(path(place))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(answer(result))
            .mount(server)
            .await;
    }

    /// An account with the domains `example.com` and `shop.example.com`, and no tunnel.
    async fn cloudflare() -> (MockServer, Cloudflare) {
        let server = MockServer::start().await;
        let zone =
            |id: &str, name: &str| json!({ "id": id, "name": name, "account": { "id": "acc" } });
        let zones = json!([zone("z1", "example.com"), zone("z2", "shop.example.com")]);
        on(&server, "GET", "/zones", zones).await;
        on(&server, "POST", "/accounts/acc/cfd_tunnel", json!({ "id": TUNNEL })).await;
        let place = format!("/accounts/acc/cfd_tunnel/{TUNNEL}");
        on(&server, "PUT", &format!("{place}/configurations"), json!({})).await;
        on(&server, "GET", &format!("{place}/token"), json!("eyJ0b2tlbg==")).await;
        on(&server, "DELETE", &format!("{place}/connections"), json!(null)).await;
        on(&server, "DELETE", &place, json!({})).await;
        for zone in ["z1", "z2"] {
            on(&server, "POST", &format!("/zones/{zone}/dns_records"), json!({})).await;
        }
        let api = Cloudflare::at(&server.uri(), "hunter2".into()).unwrap();
        (server, api)
    }

    fn tunnel() -> NewTunnel {
        NewTunnel { account_id: "acc".into(), id: TUNNEL.into(), token: "eyJ0b2tlbg==".into() }
    }

    async fn records(server: &MockServer, zone: &str, name: &str, records: Value) {
        Mock::given(method("GET"))
            .and(path(format!("/zones/{zone}/dns_records")))
            .and(query_param("name.exact", name))
            .respond_with(answer(records))
            .mount(server)
            .await;
    }

    /// The changes that were asked for: method, path and body.
    async fn changes(server: &MockServer) -> Vec<(String, String, Value)> {
        let requests = server.received_requests().await.unwrap();
        let changes = requests.iter().filter(|request| request.method.as_str() != "GET");
        changes
            .map(|request| {
                let body = serde_json::from_slice(&request.body).unwrap_or_default();
                (request.method.to_string(), request.url.path().to_owned(), body)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_new_tunnel_leads_to_caddy() {
        let (server, api) = cloudflare().await;
        on(&server, "GET", "/accounts/acc/cfd_tunnel", json!([])).await;
        let made = api.create("podnest", "acc", "http://podnest-caddy:80").await;
        let made = made.unwrap();
        assert_eq!((made.account_id.as_str(), made.id.as_str()), ("acc", TUNNEL));
        assert_eq!(made.token.expose(), "eyJ0b2tlbg==");
        let place = "/accounts/acc/cfd_tunnel".to_owned();
        let config = json!({ "config": { "ingress": [{ "service": "http://podnest-caddy:80" }] } });
        assert_eq!(
            changes(&server).await,
            [
                (
                    "POST".into(),
                    place.clone(),
                    json!({ "name": "podnest", "config_src": "cloudflare" })
                ),
                ("PUT".into(), format!("{place}/{TUNNEL}/configurations"), config),
            ]
        );
    }

    #[tokio::test]
    async fn a_tunnel_that_was_made_before_is_used_again() {
        let (server, api) = cloudflare().await;
        // The search at Cloudflare also finds names that only contain ours.
        let found = json!([
            { "id": "other", "name": "podnest-2" }, { "id": TUNNEL, "name": "podnest" }
        ]);
        on(&server, "GET", "/accounts/acc/cfd_tunnel", found).await;
        let made = api.create("podnest", "acc", "http://podnest-caddy:80").await;
        assert_eq!(made.unwrap().id, TUNNEL);
        assert!(changes(&server).await.iter().all(|(method, ..)| method == "PUT"));
    }

    #[tokio::test]
    async fn a_domain_outside_the_account_is_named() {
        let (_server, api) = cloudflare().await;
        for host in ["example.org", "myexample.com"] {
            let error = api.point(&tunnel(), host).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
            assert!(error.public_message().contains(host), "{error}");
            // Nothing can be there to remove.
            api.unpoint(&tunnel(), host).await.unwrap();
            assert_eq!(api.account_of(&[host.into()]).await.unwrap_err().code(), "invalid");
        }
        let hosts = ["example.org".to_owned(), "a.example.com".to_owned()];
        assert_eq!(api.account_of(&hosts).await.unwrap(), "acc");
    }

    #[tokio::test]
    async fn a_host_gets_a_record_in_the_closest_domain() {
        let (server, api) = cloudflare().await;
        records(&server, "z2", "a.shop.example.com", json!([])).await;
        assert!(api.point(&tunnel(), "a.shop.example.com").await.unwrap().has_certificate);
        let body = json!({
            "type": "CNAME", "name": "a.shop.example.com", "proxied": true, "ttl": 1,
            "content": format!("{TUNNEL}.cfargotunnel.com"), "comment": "Made by Podnest",
        });
        assert_eq!(
            changes(&server).await,
            [("POST".to_owned(), "/zones/z2/dns_records".to_owned(), body)]
        );
    }

    #[tokio::test]
    async fn names_two_levels_below_the_domain_need_another_certificate() {
        let (server, api) = cloudflare().await;
        for (host, covered) in
            [("example.com", true), ("*.example.com", true), ("*.apps.example.com", false)]
        {
            records(&server, "z1", host, json!([])).await;
            let pointed = api.point(&tunnel(), host).await.unwrap();
            assert_eq!(pointed.has_certificate, covered, "{host}");
        }
        let ordered = json!([
            { "status": "active", "hosts": ["*.apps.example.com"] },
            { "status": "pending_validation", "hosts": ["*.new.example.com"] }
        ]);
        on(&server, "GET", "/zones/z1/ssl/certificate_packs", ordered).await;
        for (host, covered) in [
            ("*.apps.example.com", true),
            ("a.apps.example.com", true),
            ("*.new.example.com", false),
        ] {
            records(&server, "z1", host, json!([])).await;
            let pointed = api.point(&tunnel(), host).await.unwrap();
            assert_eq!(pointed.has_certificate, covered, "{host}");
        }
    }

    #[tokio::test]
    async fn a_record_that_is_right_stays() {
        let (server, api) = cloudflare().await;
        let right = format!("{TUNNEL}.cfargotunnel.com");
        let found = json!([
            { "id": "r1", "type": "CNAME", "content": right, "proxied": true },
            { "id": "r2", "type": "TXT", "content": "\"hello\"" }
        ]);
        records(&server, "z1", "example.com", found).await;
        api.point(&tunnel(), "example.com").await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn a_record_somebody_else_made_is_never_changed() {
        let (server, api) = cloudflare().await;
        let found =
            json!([{ "id": "r1", "type": "A", "content": "198.51.100.4", "proxied": true }]);
        records(&server, "z1", "example.com", found).await;
        let error = api.point(&tunnel(), "example.com").await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(error.public_message().contains("198.51.100.4"), "{error}");
        api.unpoint(&tunnel(), "example.com").await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn removing_takes_away_our_record_and_the_tunnel() {
        let (server, api) = cloudflare().await;
        let ours = format!("{TUNNEL}.cfargotunnel.com");
        let found = json!([
            { "id": "r1", "type": "CNAME", "content": ours, "proxied": true },
            { "id": "r2", "type": "TXT", "content": "\"hello\"" }
        ]);
        records(&server, "z1", "example.com", found).await;
        on(&server, "DELETE", "/zones/z1/dns_records/r1", json!({})).await;
        api.unpoint(&tunnel(), "example.com").await.unwrap();
        api.remove(&tunnel()).await.unwrap();
        let place = format!("/accounts/acc/cfd_tunnel/{TUNNEL}");
        let paths: Vec<_> = changes(&server).await.into_iter().map(|(_, path, _)| path).collect();
        assert_eq!(
            paths,
            ["/zones/z1/dns_records/r1".to_owned(), format!("{place}/connections"), place]
        );
    }

    #[tokio::test]
    async fn a_tunnel_that_is_gone_is_removed() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let api = Cloudflare::at(&server.uri(), "hunter2".into()).unwrap();
        api.remove(&tunnel()).await.unwrap();
    }

    #[tokio::test]
    async fn a_refusal_says_what_the_token_needs_and_hides_it() {
        for status in [400, 401, 403] {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(&server).await;
            let api = Cloudflare::at(&server.uri(), "hunter2".into()).unwrap();
            let error = api.point(&tunnel(), "example.com").await.unwrap_err();
            assert_eq!(error.code(), "invalid");
            assert!(error.public_message().contains("Cloudflare Tunnel: Edit"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn cloudflares_own_words_are_passed_on() {
        let server = MockServer::start().await;
        let body =
            json!({ "success": false, "errors": [{ "code": 1, "message": "Zone is locked" }] });
        let refusal = ResponseTemplate::new(409).set_body_json(body);
        Mock::given(any()).respond_with(refusal).mount(&server).await;
        let api = Cloudflare::at(&server.uri(), "hunter2".into()).unwrap();
        let error = api.point(&tunnel(), "example.com").await.unwrap_err();
        assert!(error.public_message().contains("Zone is locked"), "{error}");
    }
}
