//! Hetzner DNS, through the zones in its Cloud API v1:
//! <https://docs.hetzner.cloud/reference/cloud#tag/zones>
//!
//! The older DNS API at dns.hetzner.com is another one, and its tokens do not work here.

use std::{net::IpAddr, time::Duration};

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
        id: "hetzner",
        name: "Hetzner",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at console.hetzner.com in the project that holds your DNS zones, under \
             Security, API tokens, with read and write access. A token of the old DNS Console \
             does not work.",
        )],
        open: |settings| Ok(Box::new(Hetzner::new(settings, "https://api.hetzner.cloud/v1")?)),
    }
}

/// How often to ask whether a change is done.
const LOOKS: u32 = 10;

struct Hetzner {
    http: Http,
    api: Url,
    token: Secret,
    /// Between two looks.
    pause: Duration,
}

#[derive(Deserialize)]
struct Zones {
    zones: Vec<ZoneAnswer>,
    meta: Meta,
}

#[derive(Deserialize)]
struct ZoneAnswer {
    id: u64,
    name: String,
}

#[derive(Deserialize)]
struct Meta {
    pagination: Pagination,
}

#[derive(Deserialize)]
struct Pagination {
    next_page: Option<u64>,
}

#[derive(Deserialize)]
struct Sets {
    rrsets: Vec<Set>,
}

/// All records with one name and type.
#[derive(Deserialize)]
struct Set {
    #[serde(rename = "type")]
    kind: String,
    records: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    value: String,
}

#[derive(Deserialize)]
struct Changed {
    action: Action,
}

#[derive(Deserialize)]
struct Action {
    id: u64,
    status: String,
}

/// The name as it stands in a record: without the domain, and `@` for the domain itself.
pub(super) fn short_name(zone: &Zone, name: &str) -> Result<String> {
    let name = name.to_lowercase();
    let zone = zone.name.to_lowercase();
    if name == zone {
        return Ok("@".into());
    }
    match name.strip_suffix(&zone).and_then(|rest| rest.strip_suffix('.')) {
        Some(short) if !short.is_empty() => Ok(short.to_owned()),
        _ => Err(Error::invalid("name", "This name is not part of the domain.")),
    }
}

/// The text of a TXT value. It can stand in quotes, in several pieces, or without any.
pub(super) fn plain_text(value: &str) -> String {
    if !value.starts_with('"') {
        return value.to_owned();
    }
    let (mut text, mut is_inside) = (String::new(), false);
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => is_inside = !is_inside,
            '\\' => text.extend(chars.next()),
            c if is_inside => text.push(c),
            _ => {}
        }
    }
    text
}

pub(super) fn is_same(value: &str, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => plain_text(value) == record.value,
        RecordKind::Cname => value.trim_end_matches('.').eq_ignore_ascii_case(&record.value),
        // An address can be written in several ways.
        RecordKind::A | RecordKind::Aaaa => {
            match (value.parse::<IpAddr>(), record.value.parse::<IpAddr>()) {
                (Ok(a), Ok(b)) => a == b,
                _ => value == record.value,
            }
        }
    }
}

/// How Hetzner wants a value: a text in quotes and in pieces of at most 255 bytes, and a target
/// with a dot at the end.
fn written(record: &Record) -> String {
    match record.kind {
        RecordKind::A | RecordKind::Aaaa => record.value.clone(),
        RecordKind::Cname => format!("{}.", record.value),
        RecordKind::Txt => {
            let mut pieces = Vec::new();
            let mut rest = record.value.as_str();
            loop {
                let (piece, after) = rest.split_at(rest.floor_char_boundary(255));
                pieces.push(format!("\"{}\"", piece.replace('\\', "\\\\").replace('"', "\\\"")));
                rest = after;
                if rest.is_empty() {
                    return pieces.join(" ");
                }
            }
        }
    }
}

impl Hetzner {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Hetzner", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
            pause: Duration::from_millis(500),
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    /// The sets at this name that have one of these types.
    async fn sets(&self, zone: &Zone, name: &str, kinds: &[RecordKind]) -> Result<Vec<Set>> {
        let mut query = vec![("name", short_name(zone, name)?), ("per_page", "50".into())];
        query.extend(kinds.iter().map(|kind| ("type", kind.as_str().to_owned())));
        let request = self.request(Method::GET, &["zones", &zone.id, "rrsets"])?.query(&query);
        Ok(self.http.json::<Sets>(request).await?.rrsets)
    }

    /// The values with the same name and type, as Hetzner writes them.
    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Vec<String>> {
        let sets = self.sets(zone, &record.name, &[record.kind]).await?;
        Ok(sets.into_iter().flat_map(|set| set.records).map(|found| found.value).collect())
    }

    /// Changes only the set with the record's name and type, and waits until that is done.
    async fn change(&self, zone: &Zone, record: &Record, what: &str, body: Value) -> Result<()> {
        let name = short_name(zone, &record.name)?;
        let path = ["zones", &zone.id, "rrsets", &name, record.kind.as_str(), "actions", what];
        let request = self.request(Method::POST, &path)?.json(&body);
        let mut action = self.http.json::<Changed>(request).await?.action;
        for _ in 0..LOOKS {
            match action.status.as_str() {
                "running" => tokio::time::sleep(self.pause).await,
                "error" => return Err(self.http.error("could not make the change.")),
                _ => return Ok(()),
            }
            let request =
                self.request(Method::GET, &["zones", "actions", &action.id.to_string()])?;
            action = self.http.json::<Changed>(request).await?.action;
        }
        Err(self.http.error("did not finish the change in time."))
    }

    async fn append(&self, zone: &Zone, record: &Record, is_first: bool) -> Result<()> {
        let mut body = json!({ "records": [{ "value": written(record) }] });
        // All records of a set share one. Hetzner refuses another one than the set has.
        if let Some(ttl) = record.ttl_seconds.filter(|_| is_first) {
            body["ttl"] = ttl.max(60).into();
        }
        self.change(zone, record, "add_records", body).await
    }
}

#[async_trait]
impl DnsProvider for Hetzner {
    async fn zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        let mut page = Some(1);
        let mut pages = 0;
        while let Some(number) = page {
            // Those in the mode "secondary" are copies of a zone at another place.
            let query = [("mode", "primary"), ("per_page", "50"), ("page", &number.to_string())];
            let answer: Zones =
                self.http.json(self.request(Method::GET, &["zones"])?.query(&query)).await?;
            zones.extend(
                answer.zones.into_iter().map(|z| Zone { id: z.id.to_string(), name: z.name }),
            );
            page = answer.meta.pagination.next_page.filter(|next| *next > number);
            pages += 1;
            self.http.check_length(pages, zones.len())?;
        }
        Ok(zones)
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let kinds = Record::leading(name).map(|record| record.kind);
        let sets = self.sets(zone, name, &kinds).await?;
        let all = sets.iter().flat_map(|set| set.records.iter().map(|found| (&set.kind, found)));
        Ok(all.map(|(kind, found)| describe(kind, name, &found.value)).collect())
    }

    async fn has(&self, zone: &Zone, record: &Record) -> Result<bool> {
        Ok(self.existing(zone, record).await?.iter().any(|value| is_same(value, record)))
    }

    async fn add(&self, zone: &Zone, record: &Record) -> Result<()> {
        let existing = self.existing(zone, record).await?;
        if existing.iter().any(|value| is_same(value, record)) {
            return Ok(());
        }
        self.append(zone, record, existing.is_empty()).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let existing = self.existing(zone, record).await?;
        match &existing[..] {
            [] => self.append(zone, record, true).await,
            [value] if is_same(value, record) => Ok(()),
            _ => {
                let body = json!({ "records": [{ "value": written(record) }] });
                self.change(zone, record, "set_records", body).await
            }
        }
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        let existing = self.existing(zone, record).await?;
        for value in existing.iter().filter(|value| is_same(value, record)) {
            let body = json!({ "records": [{ "value": value }] });
            match self.change(zone, record, "remove_records", body).await {
                Ok(()) | Err(Error::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const NAME: &str = "x.example.com";

    fn hetzner(server: &MockServer) -> Hetzner {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        let hetzner = Hetzner::new(settings, &server.uri()).unwrap();
        Hetzner { pause: Duration::ZERO, ..hetzner }
    }

    fn zone() -> Zone {
        Zone { id: "42".into(), name: "example.com".into() }
    }

    fn record(name: &str, kind: RecordKind, value: &str) -> Record {
        Record { name: name.into(), kind, value: value.into(), ttl_seconds: None }
    }

    fn action(status: &str) -> Value {
        json!({ "action": { "id": 7, "status": status, "error": null } })
    }

    /// A stand-in with these sets at one name: type and values.
    async fn holding(name: &str, sets: &[(&str, &[&str])]) -> MockServer {
        let server = MockServer::start().await;
        let sets: Vec<_> = sets
            .iter()
            .map(|(kind, values)| {
                let records: Vec<_> =
                    values.iter().map(|value| json!({ "value": value, "comment": "" })).collect();
                json!({ "id": format!("{name}/{kind}"), "name": name, "type": kind, "ttl": null,
                        "records": records, "zone": 42 })
            })
            .collect();
        let answer = json!({ "rrsets": sets, "meta": { "pagination": { "next_page": null } } });
        Mock::given(method("GET"))
            .and(path("/zones/42/rrsets"))
            .and(query_param("name", name))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201).set_body_json(action("success")))
            .mount(&server)
            .await;
        server
    }

    /// The changes that were asked for: path and body.
    async fn changes(server: &MockServer) -> Vec<(String, Value)> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.method.as_str() != "GET")
            .map(|r| (format!("{} {}", r.method, r.url.path()), r.body_json().unwrap()))
            .collect()
    }

    fn change(set: &str, what: &str, value: &str) -> (String, Value) {
        let path = format!("POST /zones/42/rrsets/{set}/actions/{what}");
        (path, json!({ "records": [{ "value": value }] }))
    }

    #[tokio::test]
    async fn hetzner_works_against_a_stand_in() {
        let server = holding("x", &[]).await;
        let record = record("X.example.com", RecordKind::A, "203.0.113.10");
        hetzner(&server).put(&zone(), &record).await.unwrap();
        assert_eq!(changes(&server).await, [change("x/A", "add_records", "203.0.113.10")]);
        let requests = server.received_requests().await.unwrap();
        assert!(requests[0].url.query().unwrap().contains("type=A"));
    }

    #[tokio::test]
    async fn the_domain_itself_is_called_at_and_a_target_ends_with_a_dot() {
        let server = holding("@", &[]).await;
        let mut record = record("example.com", RecordKind::Cname, "other.test");
        record.ttl_seconds = Some(5);
        hetzner(&server).put(&zone(), &record).await.unwrap();
        let mut expected = change("@/CNAME", "add_records", "other.test.");
        expected.1["ttl"] = 60.into();
        assert_eq!(changes(&server).await, [expected]);
    }

    #[tokio::test]
    async fn a_name_outside_the_domain_is_refused() {
        let server = MockServer::start().await;
        for name in ["x.otherexample.com", "com", ".example.com", "example.com.evil.test"] {
            let record = record(name, RecordKind::A, "203.0.113.10");
            assert!(hetzner(&server).put(&zone(), &record).await.is_err(), "{name}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_address_replaces_the_old_ones_and_only_these() {
        let server = holding("x", &[("A", &["1.1.1.1", "2.2.2.2"])]).await;
        let two = record(NAME, RecordKind::A, "2.2.2.2");
        hetzner(&server).put(&zone(), &two).await.unwrap();
        assert_eq!(changes(&server).await, [change("x/A", "set_records", "2.2.2.2")]);
    }

    #[tokio::test]
    async fn what_is_already_right_is_left_alone() {
        for (kind, found, value) in [
            (RecordKind::Aaaa, "2001:DB8:0::1", "2001:db8::1"),
            (RecordKind::Cname, "Other.test.", "other.test"),
            (RecordKind::Txt, "\"one\"", "one"),
        ] {
            let server = holding("x", &[(kind.as_str(), &[found])]).await;
            let record = record(NAME, kind, value);
            hetzner(&server).put(&zone(), &record).await.unwrap();
            hetzner(&server).add(&zone(), &record).await.unwrap();
            assert!(hetzner(&server).has(&zone(), &record).await.unwrap());
            assert!(changes(&server).await.is_empty(), "{found}");
        }
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_only_the_named_one_is_removed() {
        let server = holding("_acme", &[("TXT", &["\"one\"", "\"two\""])]).await;
        let text = |value| Record {
            ttl_seconds: Some(60),
            ..record("_acme.example.com", RecordKind::Txt, value)
        };
        let hetzner = hetzner(&server);
        hetzner.put(&zone(), &text("three")).await.unwrap();
        hetzner.remove(&zone(), &text("two")).await.unwrap();
        hetzner.remove(&zone(), &text("gone")).await.unwrap();
        // Without a time to live, because the set has one already.
        let expected = [
            change("_acme/TXT", "add_records", "\"three\""),
            change("_acme/TXT", "remove_records", "\"two\""),
        ];
        assert_eq!(changes(&server).await, expected);
    }

    #[test]
    fn a_text_comes_back_as_it_was_written() {
        let long = "ä\\\"b ".repeat(200);
        for text in ["", "plain", "a \"b\" \\ c", "\" \"", "\\", &long] {
            let written = written(&record(NAME, RecordKind::Txt, text));
            assert_eq!(plain_text(&written), text, "{written}");
            assert!(written.starts_with('"') && written.ends_with('"'));
        }
        let written = written(&record(NAME, RecordKind::Txt, &"a".repeat(300)));
        assert_eq!(written, format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(45)));
        assert_eq!(plain_text("no quotes"), "no quotes");
    }

    #[tokio::test]
    async fn a_star_stays_a_star() {
        let server = holding("*.apps", &[]).await;
        let record = record("*.apps.example.com", RecordKind::A, "203.0.113.10");
        hetzner(&server).add(&zone(), &record).await.unwrap();
        assert_eq!(changes(&server).await, [change("*.apps/A", "add_records", "203.0.113.10")]);
    }

    #[tokio::test]
    async fn a_change_that_takes_a_while_is_waited_for() {
        for (last, is_ok) in [("success", true), ("error", false), ("running", false)] {
            let server = holding("x", &[]).await;
            for (status, times) in [("running", 2), (last, 100)] {
                Mock::given(method("GET"))
                    .and(path("/zones/actions/7"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(action(status)))
                    .up_to_n_times(times)
                    .mount(&server)
                    .await;
            }
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(201).set_body_json(action("running")))
                .with_priority(1)
                .mount(&server)
                .await;
            let record = record(NAME, RecordKind::A, "203.0.113.10");
            let result = hetzner(&server).add(&zone(), &record).await;
            assert_eq!(result.is_ok(), is_ok, "{last}");
        }
    }

    #[tokio::test]
    async fn all_pages_of_zones_are_read() {
        let server = MockServer::start().await;
        for (page, next) in [(1, json!(2)), (2, json!(3)), (3, json!(null))] {
            Mock::given(path("/zones"))
                .and(query_param("page", page.to_string()))
                .and(query_param("mode", "primary"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "zones": [{ "id": page, "name": format!("{page}.test"), "mode": "primary" }],
                    "meta": { "pagination": { "page": page, "next_page": next } },
                })))
                .mount(&server)
                .await;
        }
        let zones = hetzner(&server).zones().await.unwrap();
        assert_eq!(zones.len(), 3);
        assert_eq!(zones[2], Zone { id: "3".into(), name: "3.test".into() });
    }

    #[tokio::test]
    async fn a_list_of_zones_without_an_end_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(path("/zones"))
            .respond_with(|request: &wiremock::Request| {
                let page = request.url.query_pairs().find(|(name, _)| name == "page").unwrap().1;
                let next = page.parse::<u64>().unwrap() + 1;
                // Without the limit, this ends too late instead of never.
                let next = (next < 6_000).then_some(next);
                ResponseTemplate::new(200).set_body_json(json!({
                    "zones": [], "meta": { "pagination": { "next_page": next } },
                }))
            })
            .mount(&server)
            .await;
        let error = hetzner(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = holding("x", &[("A", &["1.1.1.1"]), ("CNAME", &["a.test."])]).await;
        let found = hetzner(&server).found_at(&zone(), NAME).await.unwrap();
        assert_eq!(found, ["A x.example.com 1.1.1.1", "CNAME x.example.com a.test"]);
        let requests = server.received_requests().await.unwrap();
        let query = requests[0].url.query().unwrap();
        assert!(query.contains("type=A&type=AAAA&type=CNAME"), "{query}");
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = holding("x", &[("A", &["1.1.1.1"])]).await;
        let new = record(NAME, RecordKind::A, "2.2.2.2");
        hetzner(&server).add(&zone(), &new).await.unwrap();
        assert_eq!(changes(&server).await, [change("x/A", "add_records", "2.2.2.2")]);
    }

    #[tokio::test]
    async fn hetzner_explains_a_refusal() {
        for (status, expected) in [(401, "refused"), (423, "the zone is locked")] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_json(json!({
                "error": { "code": "x", "message": "the zone is locked, hunter2" },
            }));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = hetzner(&server).zones().await.unwrap_err();
            assert!(error.public_message().contains("Hetzner"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
