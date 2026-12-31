//! Porkbun DNS, through its API v3: <https://porkbun.com/api/json/v3/spec>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::header::HeaderValue;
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
        id: "porkbun",
        name: "Porkbun",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "api_key",
                "API key",
                "Create one at porkbun.com/account/api. Also switch on API access for each domain \
                 in its settings.",
            ),
            Field::secret(
                "secret_api_key",
                "Secret API key",
                "Shown once, together with the API key.",
            ),
        ],
        open: |settings| {
            Ok(Box::new(Porkbun::new(settings, "https://api.porkbun.com/api/json/v3")?))
        },
    }
}

struct Porkbun {
    http: Http,
    api: Url,
    api_key: Secret,
    secret_api_key: Secret,
}

#[derive(Deserialize)]
struct Domains {
    domains: Vec<Domain>,
}

#[derive(Deserialize)]
struct Domain {
    domain: String,
}

#[derive(Deserialize)]
struct Records {
    records: Vec<RecordAnswer>,
}

#[derive(Deserialize)]
struct RecordAnswer {
    id: String,
    content: String,
}

/// Porkbun gives at most this many domains at once.
const PAGE: usize = 1000;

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

fn is_same(found: &RecordAnswer, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => found.content == record.value,
        _ => found.content.trim_end_matches('.').eq_ignore_ascii_case(&record.value),
    }
}

impl Porkbun {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Porkbun", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            api_key: settings.need("api_key")?,
            secret_api_key: settings.need("secret_api_key")?,
        })
    }

    async fn call<T: DeserializeOwned>(&self, path: &[&str], body: Value) -> Result<T> {
        let url = join(&self.api, path.iter().copied())?;
        let header = |value: &Secret| {
            let mut header = HeaderValue::from_str(value.expose().trim()).map_err(|_| {
                Error::invalid("connection", "A key has a character it cannot have.")
            })?;
            header.set_sensitive(true);
            Ok::<_, Error>(header)
        };
        let request = self
            .http
            .post(url)
            .header("x-api-key", header(&self.api_key)?)
            .header("x-secret-api-key", header(&self.secret_api_key)?)
            .json(&body);
        let answer: Value = self.http.json(request).await?;
        if answer["status"] != "SUCCESS" {
            return Err(self.http.error("refused the request."));
        }
        serde_json::from_value(answer)
            .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))
    }

    /// The records with the same name and type, whatever their value.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<RecordAnswer>> {
        self.of_type(zone, record, record.kind.as_str()).await
    }

    async fn of_type(&self, zone: &Zone, record: &Record, kind: &str) -> Result<Vec<RecordAnswer>> {
        let sub = sub_domain(zone, record)?;
        let mut path = vec!["dns", "retrieveByNameType", &zone.id, kind];
        if !sub.is_empty() {
            path.push(&sub);
        }
        Ok(self.call::<Records>(&path, json!({})).await?.records)
    }

    async fn delete(&self, zone: &Zone, id: &str) -> Result<()> {
        self.call::<IgnoredAny>(&["dns", "delete", &zone.id, id], json!({})).await.map(drop)
    }
}

/// What Porkbun is told about a record.
fn body(zone: &Zone, record: &Record) -> Result<Value> {
    let mut body = json!({
        "name": sub_domain(zone, record)?,
        "type": record.kind.as_str(),
        "content": record.value,
    });
    if let Some(ttl) = record.ttl_seconds {
        // Porkbun takes nothing shorter.
        body["ttl"] = ttl.max(600).to_string().into();
    }
    Ok(body)
}

#[async_trait]
impl DnsProvider for Porkbun {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        loop {
            let body = json!({ "start": zones.len().to_string() });
            let domains = self.call::<Domains>(&["domain", "listAll"], body).await?.domains;
            let full = domains.len() >= PAGE;
            zones
                .extend(domains.into_iter().map(|d| Zone { id: d.domain.clone(), name: d.domain }));
            if !full {
                return Ok(zones);
            }
        }
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let mut all = Vec::new();
        let [record, ..] = Record::leading(name);
        // New domains at Porkbun have an ALIAS that shows an advertisement.
        for kind in ["A", "AAAA", "CNAME", "ALIAS"] {
            let found = self.of_type(zone, &record, kind).await?;
            all.extend(found.iter().map(|one| describe(kind, name, &one.content)));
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
        let body = body(zone, record)?;
        self.call::<IgnoredAny>(&["dns", "create", &zone.id], body).await.map(drop)
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let mut existing = self.existing(zone, record).await?;
        let same = existing.iter().position(|found| is_same(found, record));
        let body = body(zone, record)?;
        let create = ["dns", "create", &zone.id];
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = same {
            existing.remove(same);
        } else if existing.is_empty() {
            self.call::<IgnoredAny>(&create, body).await?;
        } else {
            let old = existing.remove(0);
            self.call::<IgnoredAny>(&["dns", "edit", &zone.id, &old.id], body).await?;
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

    fn porkbun(server: &MockServer) -> Porkbun {
        let settings = Settings::from([
            ("api_key".into(), Secret::from("pk1_key")),
            ("secret_api_key".into(), Secret::from("hunter2")),
        ]);
        Porkbun::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "example.com".into(), name: "example.com".into() }
    }

    fn record(kind: RecordKind, value: &str) -> Record {
        let name = "x.example.com".into();
        Record { name, kind, value: value.into(), ttl_seconds: None }
    }

    fn ok(mut body: Value) -> ResponseTemplate {
        body["status"] = "SUCCESS".into();
        ResponseTemplate::new(200).set_body_json(body)
    }

    /// A stand-in that holds these records of one type at `x.example.com`.
    async fn stand_in(kind: &str, records: &[(&str, &str)]) -> MockServer {
        let server = MockServer::start().await;
        let records: Vec<Value> = records
            .iter()
            .map(|(id, content)| {
                json!({
                    "id": id, "name": "x.example.com", "type": kind, "content": content,
                    "ttl": "600",
                })
            })
            .collect();
        Mock::given(path(format!("/dns/retrieveByNameType/example.com/{kind}/x")))
            .and(header("x-api-key", "pk1_key"))
            .and(header("x-secret-api-key", "hunter2"))
            .respond_with(ok(json!({ "records": records })))
            .mount(&server)
            .await;
        for start in ["/dns/create/", "/dns/edit/", "/dns/delete/"] {
            Mock::given(path_regex(format!("^{start}")))
                .respond_with(ok(json!({ "id": 7 })))
                .mount(&server)
                .await;
        }
        server
    }

    /// The changes that were asked for: path and body.
    async fn changes(server: &MockServer) -> Vec<(String, Value)> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| !r.url.path().contains("retrieve"))
            .map(|r| (r.url.path().to_string(), serde_json::from_slice(&r.body).unwrap()))
            .collect()
    }

    #[tokio::test]
    async fn porkbun_works_against_a_stand_in() {
        let server = stand_in("A", &[]).await;
        porkbun(&server).put(&zone(), &record(RecordKind::A, "203.0.113.10")).await.unwrap();
        let body = json!({ "name": "x", "type": "A", "content": "203.0.113.10" });
        assert_eq!(changes(&server).await, [("/dns/create/example.com".to_owned(), body)]);
    }

    #[tokio::test]
    async fn all_pages_of_domains_are_read() {
        let server = MockServer::start().await;
        let first: Vec<_> = (0..PAGE).map(|i| json!({ "domain": format!("{i}.test") })).collect();
        for (start, domains) in [("0", json!(first)), ("1000", json!([{ "domain": "last.test" }]))]
        {
            Mock::given(path("/domain/listAll"))
                .and(body_json(json!({ "start": start })))
                .respond_with(ok(json!({ "domains": domains })))
                .mount(&server)
                .await;
        }
        let zones = porkbun(&server).zones().await.unwrap();
        assert_eq!(zones.len(), PAGE + 1);
        assert_eq!(zones[PAGE].name, "last.test");
    }

    #[tokio::test]
    async fn a_changed_address_updates_one_record_and_removes_the_others() {
        let server = stand_in("A", &[("1", "1.1.1.1"), ("2", "2.2.2.2")]).await;
        porkbun(&server).put(&zone(), &record(RecordKind::A, "3.3.3.3")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].0, "/dns/edit/example.com/1");
        assert_eq!(changes[0].1["content"], "3.3.3.3");
        assert_eq!(changes[1].0, "/dns/delete/example.com/2");
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_only_the_named_one_is_removed() {
        let server = stand_in("TXT", &[("1", "one"), ("2", "two")]).await;
        let porkbun = porkbun(&server);
        porkbun.put(&zone(), &record(RecordKind::Txt, "one")).await.unwrap();
        porkbun.put(&zone(), &record(RecordKind::Txt, "three")).await.unwrap();
        porkbun.remove(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        porkbun.remove(&zone(), &record(RecordKind::Txt, "gone")).await.unwrap();
        let changes = changes(&server).await;
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(changes[0].1["content"], "three");
        assert_eq!(changes[1].0, "/dns/delete/example.com/2");
    }

    #[tokio::test]
    async fn the_domain_itself_has_no_part_before_it_and_a_short_ttl_is_raised() {
        let server = stand_in("A", &[]).await;
        Mock::given(path("/dns/retrieveByNameType/example.com/A"))
            .respond_with(ok(json!({ "records": [] })))
            .mount(&server)
            .await;
        let apex = Record {
            name: "example.com".into(),
            ttl_seconds: Some(60),
            ..record(RecordKind::A, "203.0.113.10")
        };
        porkbun(&server).put(&zone(), &apex).await.unwrap();
        let changes = changes(&server).await;
        let created = changes.iter().find(|c| c.0.starts_with("/dns/create")).unwrap();
        assert_eq!((&created.1["name"], &created.1["ttl"]), (&json!(""), &json!("600")));
    }

    #[tokio::test]
    async fn porkbun_explains_a_refusal() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(400).set_body_json(json!({
            "status": "ERROR", "code": "API_ACCESS_DISABLED",
            "message": "Domain is not opted in to API access. Key hunter2.",
        }));
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = porkbun(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("Porkbun"), "{error}");
        assert!(error.public_message().contains("not opted in"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = stand_in("ALIAS", &[("1", "pixie.porkbun.com")]).await;
        Mock::given(path_regex("^/dns/retrieveByNameType/"))
            .respond_with(ok(json!({ "records": [] })))
            .mount(&server)
            .await;
        let found = porkbun(&server).found_at(&zone(), "x.example.com").await.unwrap();
        assert_eq!(found, ["ALIAS x.example.com pixie.porkbun.com"]);
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = stand_in("A", &[("1", "1.1.1.1")]).await;
        let (old, new) = (record(RecordKind::A, "1.1.1.1"), record(RecordKind::A, "2.2.2.2"));
        assert!(porkbun(&server).has(&zone(), &old).await.unwrap());
        porkbun(&server).add(&zone(), &old).await.unwrap();
        porkbun(&server).add(&zone(), &new).await.unwrap();
        let body = json!({ "name": "x", "type": "A", "content": "2.2.2.2" });
        assert_eq!(changes(&server).await, [("/dns/create/example.com".to_owned(), body)]);
    }
}
