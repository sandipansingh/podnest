//! Infomaniak DNS, through its API v2: <https://developer.infomaniak.com/docs/api>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, de::DeserializeOwned, de::IgnoredAny};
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
        id: "infomaniak",
        name: "Infomaniak",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at manager.infomaniak.com under Developer, API tokens, with the scopes \
             domain:read, dns:read and dns:write.",
        )],
        open: |settings| {
            Ok(Box::new(Infomaniak::new(settings, "https://api.infomaniak.com")?))
        },
    }
}

struct Infomaniak {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Answer<T> {
    result: String,
    data: T,
}

#[derive(Deserialize)]
struct DomainAnswer {
    name: Option<String>,
    customer_name: Option<String>,
}

#[derive(Deserialize)]
struct RecordAnswer {
    id: u64,
    /// The part of the name before the zone.
    #[serde(default)]
    source: String,
    #[serde(rename = "type")]
    kind: String,
    target: String,
}

const DOMAINS_PER_PAGE: usize = 100;
const RECORDS_PER_PAGE: usize = 500;

/// The part of the record's name before the zone. Empty for the zone itself.
fn sub_domain(zone: &Zone, record: &Record) -> Result<String> {
    let name = record.name.to_lowercase();
    let zone = zone.name.to_lowercase();
    if name == zone {
        return Ok(String::new());
    }
    match name.strip_suffix(&zone).and_then(|rest| rest.strip_suffix('.')) {
        Some(sub) if !sub.is_empty() => Ok(sub.to_owned()),
        _ => Err(Error::invalid("name", "This name is not part of the domain.")),
    }
}

/// A text comes back in quotes, and a long one in several pieces.
fn unquoted(text: &str) -> String {
    let Some(inner) = text.strip_prefix('"').and_then(|text| text.strip_suffix('"')) else {
        return text.to_owned();
    };
    inner.replace("\" \"", "").replace("\\\"", "\"").replace("\\\\", "\\")
}

fn is_same(found: &RecordAnswer, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => unquoted(&found.target) == record.value,
        _ => found.target.trim_end_matches('.').eq_ignore_ascii_case(&record.value),
    }
}

impl Infomaniak {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Infomaniak", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    async fn data<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let answer: Answer<T> = self.http.json(request).await?;
        if answer.result != "success" {
            return Err(self.http.error("refused the request."));
        }
        Ok(answer.data)
    }

    async fn change(&self, request: RequestBuilder) -> Result<()> {
        self.data::<IgnoredAny>(request).await.map(drop)
    }

    /// Every page of a list. It also stops when a page brings nothing new.
    async fn all<T: DeserializeOwned, K: Ord>(
        &self,
        path: &[&str],
        per_page: usize,
        key: impl Fn(&T) -> K,
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for page in 1.. {
            let request =
                self.request(Method::GET, path)?.query(&[("page", page), ("per_page", per_page)]);
            let items: Vec<T> = self.data(request).await?;
            let full = items.len() >= per_page;
            let before = all.len();
            all.extend(items.into_iter().filter(|item| seen.insert(key(item))));
            if !full || all.len() == before {
                break;
            }
        }
        Ok(all)
    }

    /// The records with the same name and type, whatever their value.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<RecordAnswer>> {
        let sub = sub_domain(zone, record)?;
        let path = ["2", "zones", &zone.id, "records"];
        let records = self.all(&path, RECORDS_PER_PAGE, |r: &RecordAnswer| r.id).await?;
        Ok(records
            .into_iter()
            .filter(|found| {
                // The domain itself is written as a dot.
                let source = match found.source.as_str() {
                    "." | "@" => "",
                    source => source,
                };
                found.kind == record.kind.as_str() && source.eq_ignore_ascii_case(&sub)
            })
            .collect())
    }

    async fn delete(&self, zone: &Zone, id: u64) -> Result<()> {
        let id = id.to_string();
        let request = self.request(Method::DELETE, &["2", "zones", &zone.id, "records", &id])?;
        match self.change(request).await {
            Err(Error::NotFound { .. }) => Ok(()),
            result => result,
        }
    }
}

/// What Infomaniak is told to change a record, and to create it.
fn bodies(zone: &Zone, record: &Record) -> Result<(Value, Value)> {
    let sub = sub_domain(zone, record)?;
    let mut body = json!({ "target": record.value });
    if let Some(ttl) = record.ttl_seconds {
        body["ttl"] = ttl.clamp(60, 86_400).into();
    }
    let mut create = body.clone();
    create["type"] = record.kind.as_str().into();
    if !sub.is_empty() {
        create["source"] = Value::from(sub);
    }
    Ok((body, create))
}

#[async_trait]
impl DnsProvider for Infomaniak {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let path = ["2", "domains", "domains"];
        let name = |domain: &DomainAnswer| domain.name.clone().or(domain.customer_name.clone());
        let domains = self.all(&path, DOMAINS_PER_PAGE, name).await?;
        Ok(domains.iter().filter_map(name).map(|name| Zone { id: name.clone(), name }).collect())
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let mut all = Vec::new();
        for record in Record::leading(name) {
            let found = self.existing(zone, &record).await?;
            all.extend(found.iter().map(|one| describe(record.kind.as_str(), name, &one.target)));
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
        let request = self.request(Method::POST, &["2", "zones", &zone.id, "records"])?;
        self.change(request.json(&bodies(zone, record)?.1)).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let mut existing = self.existing(zone, record).await?;
        let same = existing.iter().position(|found| is_same(found, record));
        let (body, create) = bodies(zone, record)?;
        let records = ["2", "zones", &zone.id, "records"];
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = same {
            existing.remove(same);
        } else if existing.is_empty() {
            self.change(self.request(Method::POST, &records)?.json(&create)).await?;
        } else {
            let id = existing.remove(0).id.to_string();
            let request = self.request(Method::PUT, &["2", "zones", &zone.id, "records", &id])?;
            self.change(request.json(&body)).await?;
        }
        for old in existing {
            self.delete(zone, old.id).await?;
        }
        Ok(())
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        for found in self.existing(zone, record).await? {
            if is_same(&found, record) {
                self.delete(zone, found.id).await?;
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

    fn infomaniak(server: &MockServer) -> Infomaniak {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Infomaniak::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "example.com".into(), name: "example.com".into() }
    }

    fn record(kind: RecordKind, value: &str) -> Record {
        let name = "x.example.com".into();
        Record { name, kind, value: value.into(), ttl_seconds: None }
    }

    fn ok(data: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({ "result": "success", "data": data }))
    }

    /// A stand-in that holds these records: id, source, type and target.
    async fn stand_in(records: &[(u64, &str, &str, &str)]) -> MockServer {
        let server = MockServer::start().await;
        let records: Vec<Value> = records
            .iter()
            .map(|(id, source, kind, target)| {
                json!({
                    "id": id, "source": source, "type": kind, "target": target, "ttl": 3600,
                })
            })
            .collect();
        Mock::given(method("GET"))
            .and(path("/2/zones/example.com/records"))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ok(json!(records)))
            .mount(&server)
            .await;
        for name in ["POST", "PUT", "DELETE"] {
            Mock::given(method(name)).respond_with(ok(json!(true))).mount(&server).await;
        }
        server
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

    fn change(method: &str, end: &str, body: Value) -> (String, String, Value) {
        (method.into(), format!("/2/zones/example.com/records{end}"), body)
    }

    #[tokio::test]
    async fn infomaniak_works_against_a_stand_in() {
        // Records with another name or type are left alone.
        let server = stand_in(&[(1, "y", "A", "1.1.1.1"), (2, "x", "TXT", "\"a\"")]).await;
        infomaniak(&server).put(&zone(), &record(RecordKind::A, "203.0.113.10")).await.unwrap();
        let body = json!({ "type": "A", "source": "x", "target": "203.0.113.10" });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }

    #[tokio::test]
    async fn all_pages_of_domains_are_read() {
        let server = MockServer::start().await;
        let first: Vec<_> =
            (0..DOMAINS_PER_PAGE).map(|i| json!({ "name": format!("{i}.test") })).collect();
        for (page, domains) in
            [("1", json!(first)), ("2", json!([{ "customer_name": "last.test" }]))]
        {
            Mock::given(path("/2/domains/domains"))
                .and(query_param("page", page))
                .respond_with(ok(domains))
                .mount(&server)
                .await;
        }
        let zones = infomaniak(&server).zones().await.unwrap();
        assert_eq!(zones.len(), DOMAINS_PER_PAGE + 1);
        assert_eq!(zones[DOMAINS_PER_PAGE].name, "last.test");
    }

    #[tokio::test]
    async fn a_changed_address_updates_one_record_and_removes_the_others() {
        let server = stand_in(&[(1, "x", "A", "1.1.1.1"), (2, "x", "A", "2.2.2.2")]).await;
        infomaniak(&server).put(&zone(), &record(RecordKind::A, "3.3.3.3")).await.unwrap();
        assert_eq!(
            changes(&server).await,
            [
                change("PUT", "/1", json!({ "target": "3.3.3.3" })),
                change("DELETE", "/2", Value::Null),
            ]
        );
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_only_the_named_one_is_removed() {
        let server = stand_in(&[(1, "x", "TXT", "\"one\""), (2, "x", "TXT", "\"two\"")]).await;
        let infomaniak = infomaniak(&server);
        infomaniak.put(&zone(), &record(RecordKind::Txt, "one")).await.unwrap();
        infomaniak.put(&zone(), &record(RecordKind::Txt, "three")).await.unwrap();
        infomaniak.remove(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        infomaniak.remove(&zone(), &record(RecordKind::Txt, "gone")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(changes[0].2["target"], "three");
        assert_eq!(changes[1], change("DELETE", "/2", Value::Null));
    }

    #[tokio::test]
    async fn the_domain_itself_is_found_under_its_dot() {
        let server = stand_in(&[(1, ".", "A", "203.0.113.10")]).await;
        let apex = Record { name: "example.com".into(), ..record(RecordKind::A, "203.0.113.10") };
        infomaniak(&server).put(&zone(), &apex).await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn infomaniak_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = infomaniak(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("Infomaniak"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = stand_in(&[
            (1, "x", "TXT", "text"),
            (2, "x", "CNAME", "a.test."),
            (3, "y", "A", "1.1.1.1"),
        ])
        .await;
        let found = infomaniak(&server).found_at(&zone(), "x.example.com").await.unwrap();
        assert_eq!(found, ["CNAME x.example.com a.test"]);
        assert!(infomaniak(&server).found_at(&zone(), "z.example.com").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = stand_in(&[(1, "x", "A", "1.1.1.1")]).await;
        let (old, new) = (record(RecordKind::A, "1.1.1.1"), record(RecordKind::A, "2.2.2.2"));
        assert!(infomaniak(&server).has(&zone(), &old).await.unwrap());
        infomaniak(&server).add(&zone(), &old).await.unwrap();
        infomaniak(&server).add(&zone(), &new).await.unwrap();
        let body = json!({ "type": "A", "source": "x", "target": "2.2.2.2" });
        assert_eq!(changes(&server).await, [change("POST", "", body)]);
    }
}
