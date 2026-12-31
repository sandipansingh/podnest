//! OVHcloud DNS, through its API 1.0: <https://docs.ovhcloud.com/en/guides/manage-and-operate/api/first-steps>
//!
//! Every request is signed with the application secret. A change to a zone takes effect only after
//! the zone was refreshed.

use std::{
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, header::HeaderValue};
use serde::{Deserialize, de::DeserializeOwned, de::IgnoredAny};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

use super::{DnsProvider, Record, RecordKind, Zone, describe};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "ovh",
        name: "OVHcloud",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "application_key",
                "Application key",
                "Create the three keys at eu.api.ovh.com/createToken (Canada: ca.api.ovh.com, US: \
                 api.us.ovhcloud.com). Allow GET, POST, PUT and DELETE on /domain/zone*.",
            ),
            Field::secret(
                "application_secret",
                "Application secret",
                "Shown once, together with the application key.",
            ),
            Field::secret(
                "consumer_key",
                "Consumer key",
                "Shown once, together with the application key.",
            ),
            Field::text(
                "region",
                "Region",
                "Where your account is: eu, ca or us. Empty means eu.",
            )
            .optional(),
        ],
        open: |settings| {
            let api = api_of(&settings)?;
            Ok(Box::new(Ovh::new(settings, api)?))
        },
    }
}

/// The address of the region the person named.
fn api_of(settings: &Settings) -> Result<&'static str> {
    let region = settings.optional("region");
    match region.as_ref().map_or("eu", |region| region.expose().trim()).to_lowercase().as_str() {
        "eu" => Ok("https://eu.api.ovh.com/1.0"),
        "ca" => Ok("https://ca.api.ovh.com/1.0"),
        "us" => Ok("https://api.us.ovhcloud.com/1.0"),
        _ => Err(Error::invalid("region", "The region must be eu, ca or us.")),
    }
}

struct Ovh {
    http: Http,
    api: Url,
    application_key: Secret,
    application_secret: Secret,
    consumer_key: Secret,
    /// How far OVHcloud's clock is ahead of this one, in seconds. A signature holds only briefly.
    clock: OnceLock<i64>,
}

#[derive(Deserialize)]
struct RecordAnswer {
    id: u64,
    #[serde(default, rename = "subDomain")]
    sub_domain: Option<String>,
    target: String,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

fn signature(
    secret: &Secret,
    consumer: &Secret,
    method: &Method,
    url: &str,
    body: &str,
    time: i64,
) -> String {
    let text = format!("{}+{}+{method}+{url}+{body}+{time}", secret.expose(), consumer.expose());
    format!("$1${}", hex::encode(Sha1::digest(text.as_bytes())))
}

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

/// OVHcloud reads a CNAME without a dot at the end as a part of the zone.
fn target(record: &Record) -> String {
    match record.kind {
        RecordKind::Cname => format!("{}.", record.value),
        _ => record.value.clone(),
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

impl Ovh {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("OVHcloud", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            application_key: settings.need("application_key")?,
            application_secret: settings.need("application_secret")?,
            consumer_key: settings.need("consumer_key")?,
            clock: OnceLock::new(),
        })
    }

    async fn time(&self) -> Result<i64> {
        if let Some(ahead) = self.clock.get() {
            return Ok(now() + ahead);
        }
        let url = join(&self.api, ["auth", "time"])?;
        let server: i64 = self.http.json(self.http.get(url)).await?;
        Ok(now() + self.clock.get_or_init(|| server - now()))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<T> {
        let mut url = join(&self.api, path.iter().copied())?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let time = self.time().await?;
        let signature = signature(
            &self.application_secret,
            &self.consumer_key,
            &method,
            url.as_str(),
            &body,
            time,
        );
        let secret_header = |value: &Secret| {
            let mut header = HeaderValue::from_str(value.expose().trim()).map_err(|_| {
                Error::invalid("connection", "A key has a character it cannot have.")
            })?;
            header.set_sensitive(true);
            Ok::<_, Error>(header)
        };
        let mut request = self
            .http
            .request(method, url)
            .header("x-ovh-application", secret_header(&self.application_key)?)
            .header("x-ovh-consumer", secret_header(&self.consumer_key)?)
            .header("x-ovh-timestamp", time)
            .header("x-ovh-signature", signature);
        if !body.is_empty() {
            request = request.header("content-type", "application/json").body(body);
        }
        self.http.json(request).await
    }

    /// The records with the same name and type, whatever their value.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<RecordAnswer>> {
        let sub = sub_domain(zone, record)?;
        let query = [("fieldType", record.kind.as_str()), ("subDomain", sub.as_str())];
        let ids: Vec<u64> =
            self.call(Method::GET, &["domain", "zone", &zone.id, "record"], &query, None).await?;
        let mut records = Vec::new();
        for id in ids {
            let id = id.to_string();
            let path = ["domain", "zone", &zone.id, "record", &id];
            match self.call::<RecordAnswer>(Method::GET, &path, &[], None).await {
                // An empty part in the question might not narrow it, so it is checked here too.
                Ok(found)
                    if found.sub_domain.as_deref().unwrap_or("").eq_ignore_ascii_case(&sub) =>
                {
                    records.push(found);
                }
                Ok(_) | Err(Error::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(records)
    }

    async fn delete(&self, zone: &Zone, id: u64) -> Result<()> {
        let id = id.to_string();
        let path = ["domain", "zone", &zone.id, "record", &id];
        match self.call::<IgnoredAny>(Method::DELETE, &path, &[], None).await {
            Ok(_) | Err(Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn refresh(&self, zone: &Zone) -> Result<()> {
        let path = ["domain", "zone", &zone.id, "refresh"];
        self.call::<IgnoredAny>(Method::POST, &path, &[], None).await.map(drop)
    }
}

/// What OVHcloud is told to change a record, and to create it.
fn bodies(zone: &Zone, record: &Record) -> Result<(Value, Value)> {
    let sub = sub_domain(zone, record)?;
    let mut body = json!({ "subDomain": sub, "target": target(record) });
    if let Some(ttl) = record.ttl_seconds {
        body["ttl"] = ttl.max(60).into();
    }
    let mut create = body.clone();
    create["fieldType"] = record.kind.as_str().into();
    Ok((body, create))
}

#[async_trait]
impl DnsProvider for Ovh {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let names: Vec<String> = self.call(Method::GET, &["domain", "zone"], &[], None).await?;
        Ok(names.into_iter().map(|name| Zone { id: name.clone(), name }).collect())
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
        if !self.has(zone, record).await? {
            let (path, (_, create)) =
                (["domain", "zone", &zone.id, "record"], bodies(zone, record)?);
            self.call::<IgnoredAny>(Method::POST, &path, &[], Some(create)).await?;
        }
        // Also when nothing changed: an earlier try may have stopped before this.
        self.refresh(zone).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let mut existing = self.existing(zone, record).await?;
        let same = existing.iter().position(|found| is_same(found, record));
        let (body, create) = bodies(zone, record)?;
        let records = ["domain", "zone", &zone.id, "record"];
        // The new value is there before an old one goes, so the name always leads somewhere.
        if let Some(same) = same {
            existing.remove(same);
        } else if existing.is_empty() {
            self.call::<IgnoredAny>(Method::POST, &records, &[], Some(create)).await?;
        } else {
            let id = existing.remove(0).id.to_string();
            let path = ["domain", "zone", &zone.id, "record", &id];
            // A change answers with nothing, which OVHcloud writes as `null`.
            self.call::<IgnoredAny>(Method::PUT, &path, &[], Some(body)).await?;
        }
        for old in existing {
            self.delete(zone, old.id).await?;
        }
        // Also when nothing changed: an earlier try may have stopped before this.
        self.refresh(zone).await
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        for found in self.existing(zone, record).await? {
            if is_same(&found, record) {
                self.delete(zone, found.id).await?;
            }
        }
        self.refresh(zone).await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    fn settings() -> Settings {
        Settings::from([
            ("application_key".into(), Secret::from("app")),
            ("application_secret".into(), Secret::from("hunter2")),
            ("consumer_key".into(), Secret::from("consumer")),
        ])
    }

    fn ovh(server: &MockServer) -> Ovh {
        Ovh::new(settings(), &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "example.com".into(), name: "example.com".into() }
    }

    fn record(kind: RecordKind, value: &str) -> Record {
        let name = "x.example.com".into();
        Record { name, kind, value: value.into(), ttl_seconds: None }
    }

    fn ok(body: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    const RECORDS: &str = "/domain/zone/example.com/record";

    /// A stand-in that knows the time and holds these records of one type.
    async fn stand_in(kind: &str, records: &[(u64, &str)]) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(path("/auth/time")).respond_with(ok(json!(now()))).mount(&server).await;
        let ids: Vec<u64> = records.iter().map(|(id, _)| *id).collect();
        Mock::given(method("GET"))
            .and(path(RECORDS))
            .and(query_param("fieldType", kind))
            .and(query_param("subDomain", "x"))
            .respond_with(ok(json!(ids)))
            .mount(&server)
            .await;
        for (id, target) in records {
            let answer = json!({
                "id": id, "zone": "example.com", "subDomain": "x", "fieldType": kind,
                "target": target, "ttl": 0,
            });
            Mock::given(method("GET"))
                .and(path(format!("{RECORDS}/{id}")))
                .respond_with(ok(answer))
                .mount(&server)
                .await;
        }
        for name in ["POST", "PUT", "DELETE"] {
            Mock::given(method(name)).respond_with(ok(Value::Null)).mount(&server).await;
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

    fn change(method: &str, path: &str, body: Value) -> (String, String, Value) {
        (method.into(), format!("/domain/zone/example.com/{path}"), body)
    }

    #[test]
    fn a_request_is_signed_as_ovhcloud_asks() {
        // Worked out with another program from the formula in the docs.
        let signed = signature(
            &Secret::from("secret"),
            &Secret::from("consumer"),
            &Method::GET,
            "https://eu.api.ovh.com/1.0/domain/zone",
            "",
            1_800_000_000,
        );
        assert_eq!(signed, "$1$677c278b47c252bcf8d55cb0d4fe14d9f7bdc22d");
    }

    #[tokio::test]
    async fn ovhcloud_works_against_a_stand_in() {
        let server = stand_in("A", &[]).await;
        ovh(&server).put(&zone(), &record(RecordKind::A, "203.0.113.10")).await.unwrap();
        let body = json!({ "fieldType": "A", "subDomain": "x", "target": "203.0.113.10" });
        assert_eq!(
            changes(&server).await,
            [change("POST", "record", body), change("POST", "refresh", Value::Null)]
        );
        // Every request that needs it is signed with what was really sent.
        let requests = server.received_requests().await.unwrap();
        for request in requests.iter().filter(|r| r.url.path() != "/auth/time") {
            let header = |name: &str| request.headers[name].to_str().unwrap().to_owned();
            let method = Method::from_bytes(request.method.as_str().as_bytes()).unwrap();
            let url = format!("{}{}", server.uri(), &request.url[url::Position::BeforePath..]);
            let body = String::from_utf8(request.body.clone()).unwrap();
            let time = header("x-ovh-timestamp").parse().unwrap();
            let expected = signature(
                &Secret::from("hunter2"),
                &Secret::from("consumer"),
                &method,
                &url,
                &body,
                time,
            );
            assert_eq!(header("x-ovh-signature"), expected, "{url}");
            assert_eq!(header("x-ovh-application"), "app");
            assert_eq!(header("x-ovh-consumer"), "consumer");
        }
    }

    #[tokio::test]
    async fn the_zones_are_listed() {
        let server = MockServer::start().await;
        Mock::given(path("/auth/time")).respond_with(ok(json!(now()))).mount(&server).await;
        Mock::given(path("/domain/zone"))
            .respond_with(ok(json!(["example.com", "example.org"])))
            .mount(&server)
            .await;
        let zones = ovh(&server).zones().await.unwrap();
        assert_eq!(zones[1], Zone { id: "example.org".into(), name: "example.org".into() });
        assert_eq!(zones.len(), 2);
    }

    #[tokio::test]
    async fn a_changed_address_updates_one_record_and_removes_the_others() {
        let server = stand_in("A", &[(1, "1.1.1.1"), (2, "2.2.2.2")]).await;
        ovh(&server).put(&zone(), &record(RecordKind::A, "3.3.3.3")).await.unwrap();
        let body = json!({ "subDomain": "x", "target": "3.3.3.3" });
        assert_eq!(
            changes(&server).await,
            [
                change("PUT", "record/1", body),
                change("DELETE", "record/2", Value::Null),
                change("POST", "refresh", Value::Null),
            ]
        );
    }

    #[tokio::test]
    async fn a_cname_gets_a_dot_and_is_recognised_with_it() {
        let server = stand_in("CNAME", &[(1, "Shop.example.net.")]).await;
        ovh(&server).put(&zone(), &record(RecordKind::Cname, "shop.example.net")).await.unwrap();
        assert_eq!(changes(&server).await, [change("POST", "refresh", Value::Null)]);

        let server = stand_in("CNAME", &[]).await;
        ovh(&server).put(&zone(), &record(RecordKind::Cname, "shop.example.net")).await.unwrap();
        assert_eq!(changes(&server).await[0].2["target"], "shop.example.net.");
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_only_the_named_one_is_removed() {
        let server = stand_in("TXT", &[(1, "\"one\""), (2, "two")]).await;
        let ovh = ovh(&server);
        ovh.put(&zone(), &record(RecordKind::Txt, "one")).await.unwrap();
        ovh.put(&zone(), &record(RecordKind::Txt, "three")).await.unwrap();
        ovh.remove(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        ovh.remove(&zone(), &record(RecordKind::Txt, "gone")).await.unwrap();
        let changes = changes(&server).await;
        let changed: Vec<_> = changes.iter().filter(|c| !c.1.ends_with("refresh")).collect();
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert_eq!(changed[0].2["target"], "three");
        assert_eq!(
            (&*changed[1].0, &*changed[1].1),
            ("DELETE", "/domain/zone/example.com/record/2")
        );
    }

    #[test]
    fn the_region_picks_the_address() {
        assert_eq!(api_of(&settings()).unwrap(), "https://eu.api.ovh.com/1.0");
        let mut other = settings();
        other.insert("region".into(), " US ".into());
        assert_eq!(api_of(&other).unwrap(), "https://api.us.ovhcloud.com/1.0");
        other.insert("region".into(), "moon".into());
        assert_eq!(api_of(&other).unwrap_err().code(), "invalid");
    }

    #[tokio::test]
    async fn ovhcloud_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(path("/auth/time")).respond_with(ok(json!(now()))).mount(&server).await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = ovh(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("OVHcloud"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = stand_in("CNAME", &[(1, "a.test.")]).await;
        Mock::given(path(RECORDS)).respond_with(ok(json!([]))).mount(&server).await;
        let found = ovh(&server).found_at(&zone(), "x.example.com").await.unwrap();
        assert_eq!(found, ["CNAME x.example.com a.test"]);
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = stand_in("A", &[(1, "1.1.1.1")]).await;
        let (old, new) = (record(RecordKind::A, "1.1.1.1"), record(RecordKind::A, "2.2.2.2"));
        assert!(ovh(&server).has(&zone(), &old).await.unwrap());
        ovh(&server).add(&zone(), &old).await.unwrap();
        ovh(&server).add(&zone(), &new).await.unwrap();
        let body = json!({ "fieldType": "A", "subDomain": "x", "target": "2.2.2.2" });
        let refresh = change("POST", "refresh", Value::Null);
        let expected = [refresh.clone(), change("POST", "record", body), refresh];
        assert_eq!(changes(&server).await, expected);
    }
}
