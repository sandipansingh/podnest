//! Hostinger DNS, through its API: <https://developers.hostinger.com>
//!
//! The same token can buy domains and servers, so this file only ever asks for the list of domains
//! and for DNS zones. Hostinger can also replace or delete all records of a name at once. Nothing
//! here does: each change names one record with its value, so a person's mail records stay.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{
    DnsProvider, Record, RecordKind, Zone, describe,
    hetzner::{is_same, short_name},
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "hostinger",
        name: "Hostinger",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one in hPanel under Account, API. It can do everything in your account, also \
             buy things. Here Podnest only reads your domains and changes DNS records. Works for \
             domains registered at Hostinger.",
        )],
        open: |settings| {
            Ok(Box::new(Hostinger::new(settings, "https://developers.hostinger.com")?))
        },
    }
}

struct Hostinger {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Domain {
    /// Empty for a free domain that nobody has claimed yet.
    domain: Option<String>,
    status: String,
}

/// All records with one name and type.
#[derive(Deserialize)]
struct Set {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    records: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    content: String,
    #[serde(default)]
    is_disabled: bool,
}

/// The values of one name and type.
struct Existing {
    /// As Hostinger writes them, without those that are switched off.
    values: Vec<String>,
    /// Hostinger writes all of them together, which would switch such a record on.
    has_disabled: bool,
}

impl Hostinger {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Hostinger", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    /// `path` is what comes after the domain. Every request but the list of domains is made here.
    fn request(&self, method: Method, zone: &Zone, path: &[&str]) -> Result<RequestBuilder> {
        let start = ["api", "dns", "v1", "zones", &zone.id];
        let url = join(&self.api, start.iter().chain(path).copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    async fn sets(&self, zone: &Zone, name: &str) -> Result<Vec<Set>> {
        let short = short_name(zone, name)?;
        let request = self.request(Method::GET, zone, &[])?;
        let mut sets: Vec<Set> = self.http.json(request).await.map_err(|error| match error {
            Error::NotFound { .. } => self.no_zone(zone),
            error => error,
        })?;
        sets.retain(|set| set.name.eq_ignore_ascii_case(&short));
        Ok(sets)
    }

    fn no_zone(&self, zone: &Zone) -> Error {
        self.http.error(&format!(
            "has no DNS records for {}. Another provider may hold them.",
            zone.name
        ))
    }

    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Existing> {
        let sets = self.sets(zone, &record.name).await?;
        let of_kind = sets.into_iter().filter(|set| set.kind == record.kind.as_str());
        let (disabled, enabled): (Vec<_>, Vec<_>) =
            of_kind.flat_map(|set| set.records).partition(|found| found.is_disabled);
        Ok(Existing {
            values: enabled.into_iter().map(|found| found.content).collect(),
            has_disabled: !disabled.is_empty(),
        })
    }

    fn may_change(&self, record: &Record, existing: &Existing) -> Result<()> {
        if !existing.has_disabled {
            return Ok(());
        }
        Err(self.http.error(&format!(
            "has a switched off {} record at {}, and a change would switch it on. Delete it in \
             hPanel first.",
            record.kind.as_str(),
            record.name
        )))
    }

    async fn create(&self, zone: &Zone, record: &Record, is_first: bool) -> Result<()> {
        let mut body = one(zone, record, &written(record))?;
        // All records with this name and type share one, so a new one would change the others.
        if let Some(ttl) = record.ttl_seconds.filter(|_| is_first) {
            body["ttl"] = ttl.into();
        }
        let request = self.request(Method::POST, zone, &["records"])?.json(&body);
        self.http.send(request).await.map(drop).map_err(|error| match error {
            Error::NotFound { .. } => self.no_zone(zone),
            error => error,
        })
    }

    /// Without its value, Hostinger would delete every record with this name and type.
    async fn delete(&self, zone: &Zone, record: &Record, value: &str) -> Result<()> {
        let body = json!({ "filters": [one(zone, record, value)?] });
        let request = self.request(Method::DELETE, zone, &[])?.json(&body);
        match self.http.send(request).await {
            Ok(_) | Err(Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// How Hostinger is told about exactly one record.
fn one(zone: &Zone, record: &Record, value: &str) -> Result<Value> {
    Ok(json!({
        "name": short_name(zone, &record.name)?,
        "type": record.kind.as_str(),
        "content": value,
    }))
}

fn written(record: &Record) -> String {
    match record.kind {
        RecordKind::Cname => format!("{}.", record.value),
        _ => record.value.clone(),
    }
}

#[async_trait]
impl DnsProvider for Hostinger {
    async fn zones(&self) -> Result<Vec<Zone>> {
        // This address also buys a domain, with POST. Only ever read it.
        let url = join(&self.api, ["api", "domains", "v1", "portfolio"])?;
        let request = self.http.get(url).bearer_auth(self.token.expose());
        let domains: Vec<Domain> = self.http.json(request).await?;
        Ok(domains
            .into_iter()
            .filter(|domain| domain.status == "active")
            .filter_map(|domain| domain.domain)
            .map(|name| Zone { id: name.clone(), name })
            .collect())
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let sets = self.sets(zone, name).await?;
        let mut all = Vec::new();
        for kind in ["A", "AAAA", "CNAME", "ALIAS"] {
            let records = sets.iter().filter(|set| set.kind == kind).flat_map(|set| &set.records);
            let on = records.filter(|found| !found.is_disabled);
            all.extend(on.map(|found| describe(kind, name, &found.content)));
        }
        Ok(all)
    }

    async fn has(&self, zone: &Zone, record: &Record) -> Result<bool> {
        Ok(self.existing(zone, record).await?.values.iter().any(|value| is_same(value, record)))
    }

    async fn add(&self, zone: &Zone, record: &Record) -> Result<()> {
        let existing = self.existing(zone, record).await?;
        if existing.values.iter().any(|value| is_same(value, record)) {
            return Ok(());
        }
        self.may_change(record, &existing)?;
        self.create(zone, record, existing.values.is_empty()).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let existing = self.existing(zone, record).await?;
        let mut old = existing.values.clone();
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = old.iter().position(|value| is_same(value, record)) {
            old.remove(same);
            if old.is_empty() {
                return Ok(());
            }
            self.may_change(record, &existing)?;
        } else {
            self.may_change(record, &existing)?;
            if old.is_empty() {
                return self.create(zone, record, true).await;
            }
            let mut body = one(zone, record, &old.remove(0))?;
            body["new_content"] = written(record).into();
            let request = self.request(Method::PATCH, zone, &["records"])?.json(&body);
            self.http.send(request).await?;
        }
        for value in old {
            self.delete(zone, record, &value).await?;
        }
        Ok(())
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        let existing = self.existing(zone, record).await?;
        for value in existing.values.iter().filter(|value| is_same(value, record)) {
            self.may_change(record, &existing)?;
            self.delete(zone, record, value).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const NAME: &str = "x.example.com";
    const ZONE: &str = "/api/dns/v1/zones/example.com";

    fn hostinger(server: &MockServer) -> Hostinger {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Hostinger::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "example.com".into(), name: "example.com".into() }
    }

    fn record(name: &str, kind: RecordKind, value: &str) -> Record {
        Record { name: name.into(), kind, value: value.into(), ttl_seconds: None }
    }

    fn set(name: &str, kind: &str, values: &[&str]) -> Value {
        let records: Vec<_> =
            values.iter().map(|value| json!({ "content": value, "is_disabled": false })).collect();
        json!({ "name": name, "type": kind, "ttl": 14400, "records": records })
    }

    /// A stand-in whose zone has these sets, next to the records of the person's mail.
    async fn holding(sets: &[Value]) -> MockServer {
        let server = MockServer::start().await;
        let mut all = vec![
            set("@", "MX", &["5 mx1.hostinger.com.", "10 mx2.hostinger.com."]),
            set("@", "TXT", &["\"v=spf1 include:_spf.mail.hostinger.com ~all\""]),
            set("@", "A", &["9.9.9.9"]),
        ];
        all.extend_from_slice(sets);
        Mock::given(method("GET"))
            .and(path(ZONE))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(all))
            .mount(&server)
            .await;
        for change in ["POST", "PATCH", "DELETE"] {
            let answer = json!({ "message": "Request accepted" });
            Mock::given(method(change))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&server)
                .await;
        }
        server
    }

    /// The changes that were asked for: method, path after the zone, and body. It also checks what
    /// must hold for every one of them.
    async fn changes(server: &MockServer) -> Vec<(String, Value)> {
        let mut all = Vec::new();
        for request in server.received_requests().await.unwrap() {
            let path = request.url.path().strip_prefix(ZONE).expect("only this zone is touched");
            if request.method.as_str() == "GET" {
                continue;
            }
            let body: Value = request.body_json().unwrap();
            let change = format!("{} {path}", request.method);
            let named = if change == "DELETE " { &body["filters"][0] } else { &body };
            assert!(!named["content"].as_str().unwrap().is_empty(), "{change} names no value");
            assert!(named["type"] != "MX", "{change}");
            all.push((change, body));
        }
        all
    }

    fn created(name: &str, kind: &str, value: &str) -> (String, Value) {
        ("POST /records".into(), json!({ "name": name, "type": kind, "content": value }))
    }

    fn deleted(name: &str, kind: &str, value: &str) -> (String, Value) {
        let filter = json!({ "name": name, "type": kind, "content": value });
        ("DELETE ".into(), json!({ "filters": [filter] }))
    }

    #[tokio::test]
    async fn hostinger_works_against_a_stand_in() {
        let server = holding(&[]).await;
        let record = record("X.example.com", RecordKind::A, "203.0.113.10");
        hostinger(&server).put(&zone(), &record).await.unwrap();
        assert_eq!(changes(&server).await, [created("x", "A", "203.0.113.10")]);
    }

    #[tokio::test]
    async fn the_list_of_domains_is_only_read() {
        let server = MockServer::start().await;
        let domains = json!([
            { "id": 1, "domain": "example.com", "type": "domain", "status": "active" },
            { "id": null, "domain": null, "type": "free_domain", "status": "active" },
            { "id": 2, "domain": "old.test", "type": "domain", "status": "expired" },
            { "id": 3, "domain": "new.test", "type": "domain", "status": "active" },
        ]);
        Mock::given(method("GET"))
            .and(path("/api/domains/v1/portfolio"))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(domains))
            .expect(1)
            .mount(&server)
            .await;
        let zones = hostinger(&server).zones().await.unwrap();
        let names: Vec<_> = zones.iter().map(|zone| zone.name.as_str()).collect();
        assert_eq!(names, ["example.com", "new.test"]);
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_domain_itself_is_called_at_and_a_target_ends_with_a_dot() {
        let server = holding(&[]).await;
        let mut record = record("example.com", RecordKind::Cname, "other.test");
        record.ttl_seconds = Some(300);
        hostinger(&server).put(&zone(), &record).await.unwrap();
        let mut expected = created("@", "CNAME", "other.test.");
        expected.1["ttl"] = 300.into();
        assert_eq!(changes(&server).await, [expected]);
    }

    #[tokio::test]
    async fn a_name_outside_the_domain_is_refused() {
        let server = holding(&[]).await;
        let record = record("x.otherexample.com", RecordKind::A, "203.0.113.10");
        let error = hostinger(&server).put(&zone(), &record).await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_changed_address_updates_one_record_and_removes_the_others() {
        let server = holding(&[set("x", "A", &["1.1.1.1", "2.2.2.2"])]).await;
        let three = record(NAME, RecordKind::A, "3.3.3.3");
        hostinger(&server).put(&zone(), &three).await.unwrap();
        let mut updated = created("x", "A", "1.1.1.1");
        updated.0 = "PATCH /records".into();
        updated.1["new_content"] = "3.3.3.3".into();
        assert_eq!(changes(&server).await, [updated, deleted("x", "A", "2.2.2.2")]);
    }

    #[tokio::test]
    async fn what_is_already_right_is_left_alone() {
        for (kind, found, value) in [
            (RecordKind::Aaaa, "2001:DB8:0::1", "2001:db8::1"),
            (RecordKind::Cname, "Other.test.", "other.test"),
            (RecordKind::Txt, "\"one\"", "one"),
            (RecordKind::Txt, "one", "one"),
        ] {
            let server = holding(&[set("x", kind.as_str(), &[found])]).await;
            let record = record(NAME, kind, value);
            hostinger(&server).put(&zone(), &record).await.unwrap();
            hostinger(&server).add(&zone(), &record).await.unwrap();
            assert!(hostinger(&server).has(&zone(), &record).await.unwrap());
            assert!(changes(&server).await.is_empty(), "{found}");
        }
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_only_the_named_one_is_removed() {
        let server = holding(&[set("_acme", "TXT", &["\"one\"", "\"two\""])]).await;
        let text = |value| Record {
            ttl_seconds: Some(60),
            ..record("_acme.example.com", RecordKind::Txt, value)
        };
        let hostinger = hostinger(&server);
        hostinger.put(&zone(), &text("three")).await.unwrap();
        hostinger.remove(&zone(), &text("two")).await.unwrap();
        hostinger.remove(&zone(), &text("gone")).await.unwrap();
        // Without a time to live, because it would change the others too.
        let expected = [created("_acme", "TXT", "three"), deleted("_acme", "TXT", "\"two\"")];
        assert_eq!(changes(&server).await, expected);
    }

    #[tokio::test]
    async fn the_records_of_the_mail_stay_when_the_domain_itself_changes() {
        let server = holding(&[]).await;
        let hostinger = hostinger(&server);
        let address = record("example.com", RecordKind::A, "203.0.113.10");
        hostinger.put(&zone(), &address).await.unwrap();
        let text = record("example.com", RecordKind::Txt, "podnest");
        hostinger.put(&zone(), &text).await.unwrap();
        hostinger.remove(&zone(), &text).await.unwrap();
        let mut updated = created("@", "A", "9.9.9.9");
        updated.0 = "PATCH /records".into();
        updated.1["new_content"] = "203.0.113.10".into();
        assert_eq!(changes(&server).await, [updated, created("@", "TXT", "podnest")]);
    }

    #[tokio::test]
    async fn a_switched_off_record_is_never_switched_on() {
        let mut off = set("x", "A", &["1.1.1.1", "2.2.2.2"]);
        off["records"][0]["is_disabled"] = true.into();
        let server = holding(&[off]).await;
        let hostinger = hostinger(&server);
        let [one, two, three] =
            ["1.1.1.1", "2.2.2.2", "3.3.3.3"].map(|value| record(NAME, RecordKind::A, value));
        assert!(!hostinger.has(&zone(), &one).await.unwrap());
        assert_eq!(hostinger.found_at(&zone(), NAME).await.unwrap(), ["A x.example.com 2.2.2.2"]);
        for result in [
            hostinger.add(&zone(), &three).await,
            hostinger.put(&zone(), &three).await,
            hostinger.remove(&zone(), &two).await,
        ] {
            let error = result.unwrap_err();
            assert!(error.public_message().contains("hPanel"), "{error}");
        }
        // Nothing has to change for these.
        hostinger.put(&zone(), &two).await.unwrap();
        hostinger.remove(&zone(), &three).await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = holding(&[
            set("x", "ALIAS", &["a.test."]),
            set("x", "A", &["1.1.1.1"]),
            set("x", "TXT", &["\"text\""]),
            set("y", "A", &["2.2.2.2"]),
        ])
        .await;
        let found = hostinger(&server).found_at(&zone(), NAME).await.unwrap();
        assert_eq!(found, ["A x.example.com 1.1.1.1", "ALIAS x.example.com a.test"]);
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = holding(&[set("x", "A", &["1.1.1.1"])]).await;
        let new = record(NAME, RecordKind::A, "2.2.2.2");
        hostinger(&server).add(&zone(), &new).await.unwrap();
        assert_eq!(changes(&server).await, [created("x", "A", "2.2.2.2")]);
    }

    #[tokio::test]
    async fn a_domain_whose_records_are_elsewhere_is_explained() {
        let server = MockServer::start().await;
        let record = record(NAME, RecordKind::A, "2.2.2.2");
        let error = hostinger(&server).add(&zone(), &record).await.unwrap_err();
        assert!(error.public_message().contains("no DNS records for example.com"), "{error}");
    }

    #[tokio::test]
    async fn hostinger_explains_a_refusal() {
        for (status, expected) in [(401, "refused"), (422, "wrong name")] {
            let server = MockServer::start().await;
            let body = json!({ "message": "wrong name hunter2", "correlation_id": "x" });
            let answer = ResponseTemplate::new(status).set_body_json(body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = hostinger(&server).zones().await.unwrap_err();
            assert!(error.public_message().contains("Hostinger"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
