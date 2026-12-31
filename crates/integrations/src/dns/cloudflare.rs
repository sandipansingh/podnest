//! Cloudflare DNS, through its API v4: <https://developers.cloudflare.com/api/>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, de::IgnoredAny};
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
        id: "cloudflare",
        name: "Cloudflare",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at dash.cloudflare.com under My Profile, API Tokens. Choose a custom \
             token with these permissions: Zone, Zone: Read. Zone, DNS: Edit. Allow it only for \
             this domain.",
        )],
        open: |settings| {
            Ok(Box::new(Cloudflare::new(settings, "https://api.cloudflare.com/client/v4")?))
        },
    }
}

struct Cloudflare {
    http: Http,
    api: Url,
    token: Secret,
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
struct ZoneAnswer {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct RecordAnswer {
    id: String,
    content: String,
}

impl Cloudflare {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Cloudflare", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    async fn change(&self, request: RequestBuilder) -> Result<()> {
        self.http.json::<IgnoredAny>(request).await.map(drop)
    }

    /// The records with the same name and type, whatever their value.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<RecordAnswer>> {
        let request = self.request(Method::GET, &["zones", &zone.id, "dns_records"])?.query(&[
            ("type", record.kind.as_str()),
            ("name.exact", &record.name),
            ("per_page", "1000"),
        ]);
        Ok(self.http.json::<Answer<_>>(request).await?.result)
    }

    async fn delete(&self, zone: &Zone, id: &str) -> Result<()> {
        let request = self.request(Method::DELETE, &["zones", &zone.id, "dns_records", id])?;
        match self.change(request).await {
            Err(Error::NotFound { .. }) => Ok(()),
            result => result,
        }
    }
}

/// Cloudflare wants a text in quotes, but also returns old ones without.
fn content(record: &Record) -> String {
    match record.kind {
        RecordKind::Txt => {
            format!("\"{}\"", record.value.replace('\\', "\\\\").replace('"', "\\\""))
        }
        _ => record.value.clone(),
    }
}

fn is_same(found: &RecordAnswer, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => found.content == record.value || found.content == content(record),
        _ => found.content.eq_ignore_ascii_case(&record.value),
    }
}

/// What Cloudflare is told about a record.
fn body(record: &Record) -> Value {
    json!({
        "type": record.kind.as_str(),
        "name": record.name,
        "content": content(record),
        // 1 means automatic.
        "ttl": record.ttl_seconds.unwrap_or(1),
    })
}

#[async_trait]
impl DnsProvider for Cloudflare {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        for page in 1.. {
            let request = self
                .request(Method::GET, &["zones"])?
                .query(&[("page", page.to_string()), ("per_page", "50".into())]);
            let answer: Answer<Vec<ZoneAnswer>> = self.http.json(request).await?;
            zones.extend(answer.result.into_iter().map(|z| Zone { id: z.id, name: z.name }));
            if answer.result_info.is_none_or(|info| page >= info.total_pages) {
                break;
            }
        }
        Ok(zones)
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let mut all = Vec::new();
        for record in Record::leading(name) {
            let found = self.existing(zone, &record).await?;
            all.extend(found.iter().map(|one| describe(record.kind.as_str(), name, &one.content)));
        }
        Ok(all)
    }

    async fn has(&self, zone: &Zone, record: &Record) -> Result<bool> {
        Ok(self.existing(zone, record).await?.iter().any(|found| is_same(found, record)))
    }

    async fn add(&self, zone: &Zone, record: &Record) -> Result<()> {
        if self.has(zone, record).await? {
            return Ok(());
        }
        let request = self.request(Method::POST, &["zones", &zone.id, "dns_records"])?;
        self.change(request.json(&body(record))).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let mut existing = self.existing(zone, record).await?;
        let same = existing.iter().position(|found| is_same(found, record));
        let body = body(record);
        let records = ["zones", &zone.id, "dns_records"];
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = same {
            existing.remove(same);
        } else if existing.is_empty() {
            self.change(self.request(Method::POST, &records)?.json(&body)).await?;
        } else {
            // Changing it keeps what the person set on it, such as Cloudflare's proxy.
            let old = existing.remove(0);
            let request =
                self.request(Method::PATCH, &["zones", &zone.id, "dns_records", &old.id])?;
            self.change(request.json(&body)).await?;
        }
        for old in existing {
            self.delete(zone, &old.id).await?;
        }
        Ok(())
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        for found in self.existing(zone, record).await? {
            if is_same(&found, record) {
                self.delete(zone, &found.id).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    fn cloudflare(server: &MockServer) -> Cloudflare {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Cloudflare::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "z1".into(), name: "example.com".into() }
    }

    fn record(kind: RecordKind, value: &str) -> Record {
        let name = "x.example.com".into();
        Record { name, kind, value: value.into(), ttl_seconds: None }
    }

    fn ok(result: serde_json::Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "success": true, "errors": [], "messages": [], "result": result,
        }))
    }

    /// Answers the question which records exist.
    async fn existing(server: &MockServer, kind: &str, records: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path("/zones/z1/dns_records"))
            .and(query_param("type", kind))
            .and(query_param("name.exact", "x.example.com"))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ok(records))
            .mount(server)
            .await;
    }

    /// The changes that were asked for: method, path and body.
    async fn changes(server: &MockServer) -> Vec<(String, String, serde_json::Value)> {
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

    async fn accept_changes(server: &MockServer) {
        for name in ["POST", "PATCH", "DELETE"] {
            Mock::given(method(name)).respond_with(ok(json!({}))).mount(server).await;
        }
    }

    #[tokio::test]
    async fn cloudflare_works_against_a_stand_in() {
        let server = MockServer::start().await;
        existing(&server, "A", json!([])).await;
        accept_changes(&server).await;
        cloudflare(&server).put(&zone(), &record(RecordKind::A, "203.0.113.10")).await.unwrap();
        let body = json!({
            "type": "A", "name": "x.example.com", "content": "203.0.113.10", "ttl": 1,
        });
        let expected = ("POST".to_owned(), "/zones/z1/dns_records".to_owned(), body);
        assert_eq!(changes(&server).await, [expected]);
    }

    #[tokio::test]
    async fn all_pages_of_zones_are_read() {
        let server = MockServer::start().await;
        for page in 1..=2 {
            let answer = ResponseTemplate::new(200).set_body_json(json!({
                "success": true,
                "result": [{ "id": format!("z{page}"), "name": format!("{page}.test") }],
                "result_info": { "page": page, "total_pages": 2 },
            }));
            Mock::given(path("/zones"))
                .and(query_param("page", page.to_string()))
                .respond_with(answer)
                .mount(&server)
                .await;
        }
        let zones = cloudflare(&server).zones().await.unwrap();
        assert_eq!(zones.iter().map(|z| z.name.as_str()).collect::<Vec<_>>(), ["1.test", "2.test"]);
    }

    #[tokio::test]
    async fn an_address_replaces_the_old_ones() {
        let server = MockServer::start().await;
        let old =
            json!([{ "id": "r1", "content": "1.1.1.1" }, { "id": "r2", "content": "2.2.2.2" }]);
        existing(&server, "A", old).await;
        accept_changes(&server).await;
        cloudflare(&server).put(&zone(), &record(RecordKind::A, "2.2.2.2")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 1, "the right one stays: {changes:?}");
        assert_eq!((&*changes[0].0, &*changes[0].1), ("DELETE", "/zones/z1/dns_records/r1"));
    }

    #[tokio::test]
    async fn a_changed_address_updates_the_record() {
        let server = MockServer::start().await;
        existing(&server, "A", json!([{ "id": "r1", "content": "1.1.1.1" }])).await;
        accept_changes(&server).await;
        cloudflare(&server).put(&zone(), &record(RecordKind::A, "2.2.2.2")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!((&*changes[0].0, &*changes[0].1), ("PATCH", "/zones/z1/dns_records/r1"));
        assert_eq!(changes[0].2["content"], "2.2.2.2");
        assert_eq!(changes.len(), 1);
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_the_same_one_is_not() {
        let server = MockServer::start().await;
        existing(&server, "TXT", json!([{ "id": "r1", "content": "\"one\"" }])).await;
        accept_changes(&server).await;
        let cloudflare = cloudflare(&server);
        cloudflare.put(&zone(), &record(RecordKind::Txt, "one")).await.unwrap();
        assert!(changes(&server).await.is_empty());
        cloudflare.put(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, "POST");
        assert_eq!(changes[0].2["content"], "\"two\"");
    }

    #[tokio::test]
    async fn only_the_record_with_this_value_is_removed() {
        let server = MockServer::start().await;
        let two = json!([{ "id": "r1", "content": "\"one\"" }, { "id": "r2", "content": "two" }]);
        existing(&server, "TXT", two).await;
        accept_changes(&server).await;
        let cloudflare = cloudflare(&server);
        cloudflare.remove(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        cloudflare.remove(&zone(), &record(RecordKind::Txt, "gone")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 1);
        assert_eq!((&*changes[0].0, &*changes[0].1), ("DELETE", "/zones/z1/dns_records/r2"));
    }

    #[tokio::test]
    async fn cloudflare_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = cloudflare(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("Cloudflare"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = MockServer::start().await;
        existing(&server, "A", json!([{ "id": "r1", "content": "1.1.1.1" }])).await;
        existing(&server, "AAAA", json!([])).await;
        existing(&server, "CNAME", json!([{ "id": "r2", "content": "a.test" }])).await;
        let found = cloudflare(&server).found_at(&zone(), "x.example.com").await.unwrap();
        assert_eq!(found, ["A x.example.com 1.1.1.1", "CNAME x.example.com a.test"]);
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = MockServer::start().await;
        existing(&server, "A", json!([{ "id": "r1", "content": "1.1.1.1" }])).await;
        accept_changes(&server).await;
        let (old, new) = (record(RecordKind::A, "1.1.1.1"), record(RecordKind::A, "2.2.2.2"));
        assert!(cloudflare(&server).has(&zone(), &old).await.unwrap());
        cloudflare(&server).add(&zone(), &old).await.unwrap();
        cloudflare(&server).add(&zone(), &new).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!((&*changes[0].0, &changes[0].2["content"]), ("POST", &json!("2.2.2.2")));
    }
}
