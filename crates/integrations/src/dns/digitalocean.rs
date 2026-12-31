//! DigitalOcean DNS, through its API v2:
//! <https://docs.digitalocean.com/reference/api/reference/domain-records/>

use std::net::IpAddr;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{DnsProvider, Record, RecordKind, Zone, describe};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "digitalocean",
        name: "DigitalOcean",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at cloud.digitalocean.com under API, with read and write access to \
             domains.",
        )],
        open: |settings| {
            Ok(Box::new(DigitalOcean::new(settings, "https://api.digitalocean.com/v2")?))
        },
    }
}

struct DigitalOcean {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Domains {
    domains: Vec<Domain>,
    #[serde(default)]
    links: Links,
}

#[derive(Deserialize)]
struct Domain {
    name: String,
}

#[derive(Default, Deserialize)]
struct Links {
    pages: Option<Pages>,
}

#[derive(Deserialize)]
struct Pages {
    next: Option<String>,
}

#[derive(Deserialize)]
struct Records {
    domain_records: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    id: u64,
    data: String,
}

impl DigitalOcean {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("DigitalOcean", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    async fn change(&self, request: RequestBuilder) -> Result<()> {
        self.http.send(request).await.map(drop)
    }

    /// The name as DigitalOcean wants it in a record: without the domain, and `@` for the domain
    /// itself.
    fn short_name(&self, zone: &Zone, name: &str) -> Result<String> {
        if name.eq_ignore_ascii_case(&zone.name) {
            return Ok("@".into());
        }
        let outside = || self.http.error(&format!("cannot put {name} into {}.", zone.name));
        let split = name.len().checked_sub(zone.name.len() + 1).ok_or_else(outside)?;
        match (name.get(..split), name.get(split..)) {
            (Some(short), Some(end))
                if end.strip_prefix('.').is_some_and(|e| e.eq_ignore_ascii_case(&zone.name)) =>
            {
                Ok(short.into())
            }
            _ => Err(outside()),
        }
    }

    /// The records with the same name and type, whatever their value.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<Found>> {
        // Also checks that the name belongs to the domain.
        self.short_name(zone, &record.name)?;
        let request = self.request(Method::GET, &["domains", &zone.id, "records"])?.query(&[
            ("type", record.kind.as_str()),
            ("name", &record.name),
            ("per_page", "200"),
        ]);
        Ok(self.http.json::<Records>(request).await?.domain_records)
    }

    async fn delete(&self, zone: &Zone, id: u64) -> Result<()> {
        let path = ["domains", &zone.id, "records", &id.to_string()];
        match self.change(self.request(Method::DELETE, &path)?).await {
            Err(Error::NotFound { .. }) => Ok(()),
            result => result,
        }
    }
}

fn is_same(found: &Found, zone: &Zone, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => found.data == record.value,
        RecordKind::Cname => {
            let data = if found.data == "@" { &zone.name } else { &found.data };
            data.trim_end_matches('.').eq_ignore_ascii_case(&record.value)
        }
        // An address can be written in several ways.
        RecordKind::A | RecordKind::Aaaa => {
            match (found.data.parse::<IpAddr>(), record.value.parse::<IpAddr>()) {
                (Ok(a), Ok(b)) => a == b,
                _ => found.data == record.value,
            }
        }
    }
}

impl DigitalOcean {
    /// What DigitalOcean is told about a record.
    fn body(&self, zone: &Zone, record: &Record) -> Result<Value> {
        let data = match record.kind {
            // Without the dot DigitalOcean would add the domain to it.
            RecordKind::Cname => format!("{}.", record.value),
            _ => record.value.clone(),
        };
        let mut body = json!({
            "type": record.kind.as_str(),
            "name": self.short_name(zone, &record.name)?,
            "data": data,
        });
        if let Some(ttl) = record.ttl_seconds {
            // DigitalOcean refuses less.
            body["ttl"] = ttl.max(30).into();
        }
        Ok(body)
    }
}

#[async_trait]
impl DnsProvider for DigitalOcean {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        for page in 1.. {
            let request = self
                .request(Method::GET, &["domains"])?
                .query(&[("page", page.to_string()), ("per_page", "200".into())]);
            let answer: Domains = self.http.json(request).await?;
            zones.extend(
                answer.domains.into_iter().map(|d| Zone { id: d.name.clone(), name: d.name }),
            );
            if answer.links.pages.and_then(|pages| pages.next).is_none() {
                break;
            }
        }
        Ok(zones)
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let mut all = Vec::new();
        for record in Record::leading(name) {
            let found = self.existing(zone, &record).await?;
            all.extend(found.iter().map(|one| describe(record.kind.as_str(), name, &one.data)));
        }
        Ok(all)
    }

    async fn has(&self, zone: &Zone, record: &Record) -> Result<bool> {
        Ok(self.existing(zone, record).await?.iter().any(|found| is_same(found, zone, record)))
    }

    async fn add(&self, zone: &Zone, record: &Record) -> Result<()> {
        if self.has(zone, record).await? {
            return Ok(());
        }
        let request = self.request(Method::POST, &["domains", &zone.id, "records"])?;
        self.change(request.json(&self.body(zone, record)?)).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let mut existing = self.existing(zone, record).await?;
        let same = existing.iter().position(|found| is_same(found, zone, record));
        let body = self.body(zone, record)?;
        let records = ["domains", &zone.id, "records"];
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = same {
            existing.remove(same);
        } else if existing.is_empty() {
            self.change(self.request(Method::POST, &records)?.json(&body)).await?;
        } else {
            let id = existing.remove(0).id.to_string();
            let request = self.request(Method::PUT, &["domains", &zone.id, "records", &id])?;
            self.change(request.json(&body)).await?;
        }
        for old in existing {
            self.delete(zone, old.id).await?;
        }
        Ok(())
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        for found in self.existing(zone, record).await? {
            if is_same(&found, zone, record) {
                self.delete(zone, found.id).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    fn digitalocean(server: &MockServer) -> DigitalOcean {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        DigitalOcean::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "example.com".into(), name: "example.com".into() }
    }

    fn record(name: &str, kind: RecordKind, value: &str) -> Record {
        Record { name: name.into(), kind, value: value.into(), ttl_seconds: None }
    }

    /// Answers the question which records exist.
    async fn existing(server: &MockServer, kind: &str, name: &str, records: Value) {
        Mock::given(method("GET"))
            .and(path("/domains/example.com/records"))
            .and(query_param("type", kind))
            .and(query_param("name", name))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "domain_records": records, "links": {}, "meta": {},
            })))
            .mount(server)
            .await;
    }

    async fn accept_changes(server: &MockServer) {
        for name in ["POST", "PUT", "DELETE"] {
            Mock::given(method(name)).respond_with(ResponseTemplate::new(204)).mount(server).await;
        }
    }

    /// The changes that were asked for: method, path and body.
    async fn changes(server: &MockServer) -> Vec<(String, String, Value)> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.method.as_str() != "GET")
            .map(|r| {
                let body = serde_json::from_slice(&r.body).unwrap_or_default();
                (r.method.to_string(), r.url.path().to_string(), body)
            })
            .collect()
    }

    fn change(method: &str, path: &str, body: Value) -> (String, String, Value) {
        (method.to_owned(), format!("/domains/example.com/records{path}"), body)
    }

    #[tokio::test]
    async fn digitalocean_works_against_a_stand_in() {
        let server = MockServer::start().await;
        existing(&server, "A", "x.example.com", json!([])).await;
        accept_changes(&server).await;
        let record = record("x.example.com", RecordKind::A, "203.0.113.10");
        digitalocean(&server).put(&zone(), &record).await.unwrap();
        let body = json!({ "type": "A", "name": "x", "data": "203.0.113.10" });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }

    #[tokio::test]
    async fn the_domain_itself_is_called_at_and_a_target_ends_with_a_dot() {
        let server = MockServer::start().await;
        existing(&server, "CNAME", "example.com", json!([])).await;
        accept_changes(&server).await;
        let mut record = record("example.com", RecordKind::Cname, "other.test");
        record.ttl_seconds = Some(5);
        digitalocean(&server).put(&zone(), &record).await.unwrap();
        let body = json!({ "type": "CNAME", "name": "@", "data": "other.test.", "ttl": 30 });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }

    #[tokio::test]
    async fn a_name_outside_the_domain_is_refused() {
        let server = MockServer::start().await;
        let record = record("x.otherexample.com", RecordKind::A, "203.0.113.10");
        let error = digitalocean(&server).put(&zone(), &record).await.unwrap_err();
        assert!(error.public_message().contains("example.com"), "{error}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_address_replaces_the_old_ones() {
        let server = MockServer::start().await;
        let old = json!([{ "id": 1, "data": "1.1.1.1" }, { "id": 2, "data": "2.2.2.2" }]);
        existing(&server, "A", "x.example.com", old).await;
        accept_changes(&server).await;
        let record = record("x.example.com", RecordKind::A, "2.2.2.2");
        digitalocean(&server).put(&zone(), &record).await.unwrap();
        assert_eq!(changes(&server).await, [change("DELETE", "/1", Value::Null)]);
    }

    #[tokio::test]
    async fn a_changed_address_updates_the_record() {
        let server = MockServer::start().await;
        existing(&server, "A", "x.example.com", json!([{ "id": 1, "data": "1.1.1.1" }])).await;
        accept_changes(&server).await;
        let record = record("x.example.com", RecordKind::A, "2.2.2.2");
        digitalocean(&server).put(&zone(), &record).await.unwrap();
        let body = json!({ "type": "A", "name": "x", "data": "2.2.2.2" });
        assert_eq!(changes(&server).await, [change("PUT", "/1", body)]);
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_the_same_one_is_not() {
        let server = MockServer::start().await;
        existing(&server, "TXT", "x.example.com", json!([{ "id": 1, "data": "one" }])).await;
        accept_changes(&server).await;
        let digitalocean = digitalocean(&server);
        let one = record("x.example.com", RecordKind::Txt, "one");
        digitalocean.put(&zone(), &one).await.unwrap();
        assert!(changes(&server).await.is_empty());
        let two = record("x.example.com", RecordKind::Txt, "two");
        digitalocean.put(&zone(), &two).await.unwrap();
        let body = json!({ "type": "TXT", "name": "x", "data": "two" });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }

    #[tokio::test]
    async fn only_the_record_with_this_value_is_removed() {
        let server = MockServer::start().await;
        let two = json!([{ "id": 1, "data": "one" }, { "id": 2, "data": "two" }]);
        existing(&server, "TXT", "x.example.com", two).await;
        accept_changes(&server).await;
        let digitalocean = digitalocean(&server);
        for value in ["two", "gone"] {
            let record = record("x.example.com", RecordKind::Txt, value);
            digitalocean.remove(&zone(), &record).await.unwrap();
        }
        assert_eq!(changes(&server).await, [change("DELETE", "/2", Value::Null)]);
    }

    #[tokio::test]
    async fn all_pages_of_domains_are_read() {
        let server = MockServer::start().await;
        for page in 1..=2 {
            let links = if page == 1 { json!({ "pages": { "next": "x" } }) } else { json!({}) };
            Mock::given(path("/domains"))
                .and(query_param("page", page.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "domains": [{ "name": format!("{page}.test") }], "links": links,
                })))
                .mount(&server)
                .await;
        }
        let zones = digitalocean(&server).zones().await.unwrap();
        assert_eq!(zones.iter().map(|z| z.id.as_str()).collect::<Vec<_>>(), ["1.test", "2.test"]);
    }

    #[tokio::test]
    async fn digitalocean_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = digitalocean(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("DigitalOcean"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = MockServer::start().await;
        let name = "x.example.com";
        existing(&server, "A", name, json!([{ "id": 1, "data": "1.1.1.1" }])).await;
        existing(&server, "AAAA", name, json!([])).await;
        existing(&server, "CNAME", name, json!([{ "id": 2, "data": "a.test." }])).await;
        let found = digitalocean(&server).found_at(&zone(), name).await.unwrap();
        assert_eq!(found, ["A x.example.com 1.1.1.1", "CNAME x.example.com a.test"]);
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = MockServer::start().await;
        let name = "x.example.com";
        existing(&server, "A", name, json!([{ "id": 1, "data": "1.1.1.1" }])).await;
        accept_changes(&server).await;
        let [old, new] = ["1.1.1.1", "2.2.2.2"].map(|value| record(name, RecordKind::A, value));
        assert!(digitalocean(&server).has(&zone(), &old).await.unwrap());
        digitalocean(&server).add(&zone(), &old).await.unwrap();
        digitalocean(&server).add(&zone(), &new).await.unwrap();
        let body = json!({ "type": "A", "name": "x", "data": "2.2.2.2" });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }
}
