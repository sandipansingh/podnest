//! Amazon Route 53, through its REST API:
//! <https://docs.aws.amazon.com/Route53/latest/APIReference/>
//!
//! Route 53 holds all records of one name and type as one set, so a change writes the whole set.

use std::{net::IpAddr, time::SystemTime};

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use quick_xml::escape::partial_escape;
use reqwest::Method;
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use super::{DnsProvider, Record, RecordKind, Zone, describe};
use crate::{
    Field, Label, Provider, Settings,
    aws::{Signer, set_query},
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "route53",
        name: "Amazon Route 53",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "access_key_id",
                "Access key ID",
                "Create an access key for an IAM user at console.aws.amazon.com under IAM, Users, \
                 Security credentials. The user needs route53:ListHostedZones, \
                 route53:ListResourceRecordSets and route53:ChangeResourceRecordSets.",
            ),
            Field::secret(
                "secret_access_key",
                "Secret access key",
                "Shown once, when you create the access key.",
            ),
        ],
        open: |settings| {
            Ok(Box::new(Route53::new(settings, "https://route53.amazonaws.com")?))
        },
    }
}

/// Used for a new set when the record does not say. Route 53 has no default of its own.
const TTL: u32 = 300;

const VERSION: &str = "2013-04-01";

struct Route53 {
    http: Http,
    api: Url,
    signer: Signer,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostedZones {
    hosted_zones: HostedZoneList,
    is_truncated: bool,
    next_marker: Option<String>,
}

#[derive(Deserialize)]
struct HostedZoneList {
    #[serde(rename = "HostedZone", default)]
    zones: Vec<HostedZone>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostedZone {
    id: String,
    name: String,
    config: Option<ZoneConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ZoneConfig {
    #[serde(default)]
    private_zone: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Sets {
    resource_record_sets: SetList,
}

#[derive(Deserialize)]
struct SetList {
    #[serde(rename = "ResourceRecordSet", default)]
    sets: Vec<Set>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Set {
    name: String,
    #[serde(rename = "Type")]
    kind: String,
    /// Only sets that share their name by a routing policy have one.
    set_identifier: Option<String>,
    #[serde(rename = "TTL")]
    ttl: Option<u32>,
    /// Missing for an alias.
    resource_records: Option<Values>,
}

#[derive(Deserialize)]
struct Values {
    #[serde(rename = "ResourceRecord", default)]
    records: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Value {
    value: String,
}

/// The plain set of one name and type, as Route 53 wrote it.
struct Existing {
    ttl: u32,
    values: Vec<String>,
}

impl Route53 {
    fn new(mut settings: Settings, api: &str) -> Result<Self> {
        // Copied keys often bring a space or a new line along.
        for value in settings.values_mut() {
            *value = Secret::from(value.expose().trim());
        }
        let key = |id| {
            let value = settings.need(id)?;
            // It goes into a header.
            if !value.expose().bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Error::invalid(id, "This has characters that a key cannot have."));
            }
            Ok(value)
        };
        let signer = Signer {
            access_key_id: key("access_key_id")?,
            secret_access_key: key("secret_access_key")?,
            session_token: None,
            // Route 53 is one service for the whole world, signed for this region.
            region: "us-east-1".into(),
            service: "route53",
        };
        Ok(Self {
            http: Http::new("Route 53", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            signer,
        })
    }

    /// Signs the request the way all of AWS wants it, sends it and reads the XML answer.
    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: String,
    ) -> Result<T> {
        let mut url = join(&self.api, [VERSION].into_iter().chain(path.iter().copied()))?;
        set_query(&mut url, query);
        let headers = self.signer.sign(&method, &url, &[], body.as_bytes(), SystemTime::now());
        let request = headers
            .into_iter()
            .fold(self.http.request(method, url), |request, (name, v)| request.header(name, v))
            .body(body);
        let answer = self.http.send(request).await?;
        let text = answer.text().await.map_err(|error| self.http.failed(error))?;
        // The error of the parser can quote the answer, so it is left out.
        quick_xml::de::from_str(&text)
            .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))
    }

    async fn existing(&self, zone: &Zone, record: &Record) -> Result<Option<Existing>> {
        let name = format!("{}.", record.name);
        // The list starts at this name and type and goes on with whatever comes after.
        let query = [("name", name.as_str()), ("type", record.kind.as_str()), ("maxitems", "100")];
        let path = ["hostedzone", &zone.id, "rrset"];
        let answer: Sets = self.call(Method::GET, &path, &query, String::new()).await?;
        Ok(answer
            .resource_record_sets
            .sets
            .into_iter()
            .filter(|set| {
                set.kind == record.kind.as_str()
                    && set.set_identifier.is_none()
                    && plain_name(&set.name).eq_ignore_ascii_case(&record.name)
            })
            .find_map(|set| {
                let values = set.resource_records?.records.into_iter().map(|r| r.value).collect();
                Some(Existing { ttl: set.ttl.unwrap_or(TTL), values })
            }))
    }

    /// Sends one batch, which Route 53 does completely or not at all.
    async fn change(&self, zone: &Zone, changes: String) -> Result<()> {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ChangeResourceRecordSetsRequest xmlns=\"https://route53.amazonaws.com/doc/{VERSION}/\">\
             <ChangeBatch><Changes>{changes}</Changes></ChangeBatch>\
             </ChangeResourceRecordSetsRequest>"
        );
        let path = ["hostedzone", &zone.id, "rrset"];
        self.call::<serde::de::IgnoredAny>(Method::POST, &path, &[], body).await.map(drop)
    }
}

fn one_change(action: &str, record: &Record, ttl: u32, values: &[String]) -> String {
    let values: String = values
        .iter()
        .map(|v| format!("<ResourceRecord><Value>{}</Value></ResourceRecord>", partial_escape(v)))
        .collect();
    format!(
        "<Change><Action>{action}</Action><ResourceRecordSet><Name>{}.</Name><Type>{}</Type>\
         <TTL>{ttl}</TTL><ResourceRecords>{values}</ResourceRecords></ResourceRecordSet></Change>",
        partial_escape(&record.name),
        record.kind.as_str(),
    )
}

/// How Route 53 wants a value: a text in quotes, in pieces of at most 255 bytes, with everything
/// unusual as `\` and three octal digits.
fn written(record: &Record) -> String {
    if record.kind != RecordKind::Txt {
        return record.value.clone();
    }
    let piece = |bytes: &[u8]| {
        let inner: String = bytes
            .iter()
            .map(|&b| match b {
                b'"' | b'\\' => format!("\\{}", b as char),
                b' '..=b'~' => (b as char).to_string(),
                _ => format!("\\{b:03o}"),
            })
            .collect();
        format!("\"{inner}\"")
    };
    let pieces: Vec<_> = record.value.as_bytes().chunks(255).map(piece).collect();
    if pieces.is_empty() { "\"\"".into() } else { pieces.join(" ") }
}

/// Undoes `\` and three octal digits, or `\` and one character.
fn unescape(bytes: &mut impl Iterator<Item = u8>) -> Option<u8> {
    let first = bytes.next()?;
    let digit = |b: u8| (b'0'..=b'7').contains(&b).then(|| u32::from(b - b'0'));
    let Some(high) = digit(first) else { return Some(first) };
    let value = high * 64 + digit(bytes.next()?)? * 8 + digit(bytes.next()?)?;
    u8::try_from(value).ok()
}

/// The text of a TXT value: what is inside all its quotes, put together.
fn text(value: &str) -> Vec<u8> {
    let (mut text, mut quoted) = (Vec::new(), false);
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' => text.extend(unescape(&mut bytes)),
            _ if quoted => text.push(byte),
            _ => {}
        }
    }
    text
}

/// Route 53 writes a dot at the end of a name, and `\052` for a `*`.
fn plain_name(name: &str) -> String {
    let mut plain = Vec::new();
    let mut bytes = name.trim_end_matches('.').bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' => plain.extend(unescape(&mut bytes)),
            _ => plain.push(byte),
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

fn is_same(value: &str, record: &Record) -> bool {
    match record.kind {
        RecordKind::Txt => text(value) == record.value.as_bytes(),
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

#[async_trait]
impl DnsProvider for Route53 {
    /// Private zones are left out: nobody outside Amazon's network can see their records.
    async fn zones(&self) -> Result<Vec<Zone>> {
        let mut zones = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let query: Vec<_> = marker.iter().map(|m| ("marker", m.as_str())).collect();
            let answer: HostedZones =
                self.call(Method::GET, &["hostedzone"], &query, String::new()).await?;
            zones.extend(
                answer
                    .hosted_zones
                    .zones
                    .into_iter()
                    .filter(|zone| !zone.config.as_ref().is_some_and(|c| c.private_zone))
                    .map(|zone| Zone {
                        id: zone.id.trim_start_matches("/hostedzone/").to_owned(),
                        name: plain_name(&zone.name),
                    }),
            );
            marker = answer.next_marker.filter(|_| answer.is_truncated);
            if marker.is_none() {
                return Ok(zones);
            }
        }
    }

    async fn found_at(&self, zone: &Zone, name: &str) -> Result<Vec<String>> {
        let start = format!("{name}.");
        let query = [("name", start.as_str()), ("maxitems", "100")];
        let path = ["hostedzone", &zone.id, "rrset"];
        let answer: Sets = self.call(Method::GET, &path, &query, String::new()).await?;
        let kinds = Record::leading(name).map(|record| record.kind.as_str());
        let mut all = Vec::new();
        for set in answer.resource_record_sets.sets {
            if !kinds.contains(&&*set.kind) || !plain_name(&set.name).eq_ignore_ascii_case(name) {
                continue;
            }
            match set.resource_records {
                Some(values) => all
                    .extend(values.records.iter().map(|one| describe(&set.kind, name, &one.value))),
                None => all.push(describe(&set.kind, name, "alias")),
            }
        }
        Ok(all)
    }

    async fn has(&self, zone: &Zone, record: &Record) -> Result<bool> {
        let existing = self.existing(zone, record).await?;
        Ok(existing.is_some_and(|set| set.values.iter().any(|value| is_same(value, record))))
    }

    async fn add(&self, zone: &Zone, record: &Record) -> Result<()> {
        // Unlike an UPSERT, a CREATE fails if somebody else changed the set meanwhile, and so loses
        // nobody's value.
        let changes = match self.existing(zone, record).await? {
            None => {
                one_change("CREATE", record, record.ttl_seconds.unwrap_or(TTL), &[written(record)])
            }
            Some(old) if old.values.iter().any(|value| is_same(value, record)) => return Ok(()),
            Some(old) => {
                let values = [&old.values[..], &[written(record)]].concat();
                one_change("DELETE", record, old.ttl, &old.values)
                    + &one_change("CREATE", record, record.ttl_seconds.unwrap_or(old.ttl), &values)
            }
        };
        self.change(zone, changes).await
    }

    async fn put(&self, zone: &Zone, record: &Record) -> Result<()> {
        if record.kind == RecordKind::Txt {
            return self.add(zone, record).await;
        }
        let old = self.existing(zone, record).await?;
        if old.as_ref().is_some_and(|old| matches!(&*old.values, [one] if is_same(one, record))) {
            return Ok(());
        }
        let ttl = record.ttl_seconds.or(old.map(|old| old.ttl)).unwrap_or(TTL);
        self.change(zone, one_change("UPSERT", record, ttl, &[written(record)])).await
    }

    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()> {
        let Some(old) = self.existing(zone, record).await? else { return Ok(()) };
        let keep: Vec<_> =
            old.values.iter().filter(|value| !is_same(value, record)).cloned().collect();
        if keep.len() == old.values.len() {
            return Ok(());
        }
        // A DELETE has to say exactly what is there.
        let mut changes = one_change("DELETE", record, old.ttl, &old.values);
        if !keep.is_empty() {
            changes += &one_change("CREATE", record, old.ttl, &keep);
        }
        self.change(zone, changes).await
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    fn route53(server: &MockServer) -> Route53 {
        let settings = Settings::from([
            ("access_key_id".into(), Secret::from("AKIDEXAMPLE")),
            ("secret_access_key".into(), Secret::from("hunter2")),
        ]);
        Route53::new(settings, &server.uri()).unwrap()
    }

    fn zone() -> Zone {
        Zone { id: "Z1".into(), name: "example.com".into() }
    }

    fn record(kind: RecordKind, value: &str) -> Record {
        let name = "x.example.com".into();
        Record { name, kind, value: value.into(), ttl_seconds: None }
    }

    fn xml(body: String) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body, "text/xml")
    }

    fn set(name: &str, kind: &str, ttl: u32, values: &[&str]) -> String {
        let values: String = values
            .iter()
            .map(|v| format!("<ResourceRecord><Value>{v}</Value></ResourceRecord>"))
            .collect();
        format!(
            "<ResourceRecordSet><Name>{name}</Name><Type>{kind}</Type><TTL>{ttl}</TTL>\
             <ResourceRecords>{values}</ResourceRecords></ResourceRecordSet>"
        )
    }

    /// Answers the question which records exist, and accepts changes.
    async fn existing(server: &MockServer, sets: String) {
        let answer = format!(
            "<?xml version=\"1.0\"?><ListResourceRecordSetsResponse><ResourceRecordSets>{sets}\
             </ResourceRecordSets><IsTruncated>false</IsTruncated></ListResourceRecordSetsResponse>"
        );
        Mock::given(method("GET"))
            .and(path("/2013-04-01/hostedzone/Z1/rrset"))
            .respond_with(xml(answer))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/2013-04-01/hostedzone/Z1/rrset"))
            .respond_with(xml("<ChangeResourceRecordSetsResponse/>".into()))
            .mount(server)
            .await;
    }

    /// The change batches that were sent: each a list of action and record set.
    async fn changes(server: &MockServer) -> Vec<String> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| {
                let body = String::from_utf8(r.body.clone()).unwrap();
                let start = body.find("<Changes>").unwrap() + "<Changes>".len();
                body[start..body.find("</Changes>").unwrap()].to_owned()
            })
            .collect()
    }

    fn change(action: &str, kind: &str, ttl: u32, values: &[&str]) -> String {
        let set = set("x.example.com.", kind, ttl, values);
        format!("<Change><Action>{action}</Action>{set}</Change>")
    }

    #[tokio::test]
    async fn route53_works_against_a_stand_in() {
        let server = MockServer::start().await;
        existing(&server, String::new()).await;
        route53(&server).put(&zone(), &record(RecordKind::A, "203.0.113.10")).await.unwrap();
        assert_eq!(changes(&server).await, [change("UPSERT", "A", 300, &["203.0.113.10"])]);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests[0].url.query(), Some("maxitems=100&name=x.example.com.&type=A"));
        for request in requests {
            let sign = request.headers["authorization"].to_str().unwrap();
            assert!(sign.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"), "{sign}");
            assert!(sign.contains("/us-east-1/route53/aws4_request"), "{sign}");
            assert!(request.headers.contains_key("x-amz-date"));
            assert!(!sign.contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn an_address_that_is_already_right_is_left_alone() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "A", 60, &["2.2.2.2"])).await;
        route53(&server).put(&zone(), &record(RecordKind::A, "2.2.2.2")).await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn an_address_replaces_the_old_ones() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "A", 60, &["1.1.1.1", "2.2.2.2"])).await;
        route53(&server).put(&zone(), &record(RecordKind::A, "2.2.2.2")).await.unwrap();
        // What the person set as the time to live stays.
        assert_eq!(changes(&server).await, [change("UPSERT", "A", 60, &["2.2.2.2"])]);
    }

    #[tokio::test]
    async fn a_second_text_is_added_and_the_same_one_is_not() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "TXT", 60, &["\"one\""])).await;
        let route53 = route53(&server);
        route53.put(&zone(), &record(RecordKind::Txt, "one")).await.unwrap();
        assert!(changes(&server).await.is_empty());
        route53.put(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        // Both in one batch, which fails as a whole if the set changed in between.
        let batch = change("DELETE", "TXT", 60, &["\"one\""])
            + &change("CREATE", "TXT", 60, &["\"one\"", "\"two\""]);
        assert_eq!(changes(&server).await, [batch]);
    }

    #[tokio::test]
    async fn only_the_record_with_this_value_is_removed() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "TXT", 60, &["\"one\"", "\"two\""])).await;
        let route53 = route53(&server);
        route53.remove(&zone(), &record(RecordKind::Txt, "gone")).await.unwrap();
        assert!(changes(&server).await.is_empty());
        route53.remove(&zone(), &record(RecordKind::Txt, "two")).await.unwrap();
        let batch = change("DELETE", "TXT", 60, &["\"one\"", "\"two\""])
            + &change("CREATE", "TXT", 60, &["\"one\""]);
        assert_eq!(changes(&server).await, [batch]);
    }

    #[tokio::test]
    async fn the_last_value_takes_the_set_with_it() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "CNAME", 60, &["Other.test."])).await;
        route53(&server).remove(&zone(), &record(RecordKind::Cname, "other.test")).await.unwrap();
        assert_eq!(changes(&server).await, [change("DELETE", "CNAME", 60, &["Other.test."])]);
    }

    #[tokio::test]
    async fn other_names_types_and_special_sets_are_not_touched() {
        let server = MockServer::start().await;
        // The list starts at the name asked for and goes on with whatever comes next.
        let weighted = "<ResourceRecordSet><Name>x.example.com.</Name><Type>A</Type>\
            <SetIdentifier>one</SetIdentifier><Weight>1</Weight><TTL>60</TTL><ResourceRecords>\
            <ResourceRecord><Value>1.1.1.1</Value></ResourceRecord></ResourceRecords>\
            </ResourceRecordSet>";
        let alias = "<ResourceRecordSet><Name>x.example.com.</Name><Type>A</Type><AliasTarget>\
            <DNSName>lb.test.</DNSName></AliasTarget></ResourceRecordSet>";
        let sets = [
            weighted.to_owned(),
            alias.to_owned(),
            set("x.example.com.", "AAAA", 60, &["1.1.1.1"]),
            set("y.example.com.", "A", 60, &["1.1.1.1"]),
        ];
        existing(&server, sets.concat()).await;
        route53(&server).remove(&zone(), &record(RecordKind::A, "1.1.1.1")).await.unwrap();
        assert!(changes(&server).await.is_empty());
    }

    #[tokio::test]
    async fn a_star_and_a_long_text_are_written_as_route53_wants_them() {
        let server = MockServer::start().await;
        existing(&server, set("\\052.example.com.", "TXT", 60, &["\"a\\\"b\""])).await;
        let route53 = route53(&server);
        let mut star = record(RecordKind::Txt, "a\"b");
        star.name = "*.example.com".into();
        route53.put(&zone(), &star).await.unwrap();
        assert!(changes(&server).await.is_empty(), "found under its escaped name");

        star.value = "k".repeat(300);
        route53.put(&zone(), &star).await.unwrap();
        let expected = format!("\"{}\" \"{}\"", "k".repeat(255), "k".repeat(45));
        let body = changes(&server).await.remove(0).replace("&quot;", "\"");
        assert!(body.contains(&expected), "{body}");
    }

    #[tokio::test]
    async fn all_pages_of_zones_are_read_and_private_ones_skipped() {
        let server = MockServer::start().await;
        let zone = |id: &str, name: &str, private: bool| {
            format!(
                "<HostedZone><Id>/hostedzone/{id}</Id><Name>{name}</Name><Config>\
                 <PrivateZone>{private}</PrivateZone></Config></HostedZone>"
            )
        };
        let page = |zones: String, next: &str| {
            xml(format!(
                "<ListHostedZonesResponse><HostedZones>{zones}</HostedZones>{next}</ListHostedZonesResponse>"
            ))
        };
        Mock::given(path("/2013-04-01/hostedzone"))
            .and(query_param("marker", "Z2"))
            .respond_with(page(zone("Z2", "two.test.", false), "<IsTruncated>false</IsTruncated>"))
            .with_priority(1)
            .mount(&server)
            .await;
        let first = zone("Z1", "one.test.", false) + &zone("Z9", "in.test.", true);
        Mock::given(path("/2013-04-01/hostedzone"))
            .respond_with(page(first, "<IsTruncated>true</IsTruncated><NextMarker>Z2</NextMarker>"))
            .mount(&server)
            .await;
        let zones = route53(&server).zones().await.unwrap();
        let expected = [("Z1", "one.test"), ("Z2", "two.test")]
            .map(|(id, name)| Zone { id: id.into(), name: name.into() });
        assert_eq!(zones, expected);
    }

    #[tokio::test]
    async fn a_rejected_change_shows_amazons_reason() {
        let server = MockServer::start().await;
        let answer = "<ErrorResponse><Error><Code>InvalidChangeBatch</Code>\
            <Message>The set is already there</Message></Error></ErrorResponse>";
        Mock::given(any())
            .respond_with(ResponseTemplate::new(400).set_body_raw(answer, "text/xml"))
            .mount(&server)
            .await;
        let error = route53(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("The set is already there"), "{error}");
    }

    #[tokio::test]
    async fn route53_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = route53(&server).zones().await.unwrap_err();
        assert!(error.public_message().contains("Route 53"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn whatever_leads_visitors_somewhere_is_found() {
        let server = MockServer::start().await;
        let alias = "<ResourceRecordSet><Name>x.example.com.</Name><Type>AAAA</Type><AliasTarget>\
            <DNSName>lb.test.</DNSName></AliasTarget></ResourceRecordSet>";
        let sets = [
            set("x.example.com.", "A", 60, &["1.1.1.1", "2.2.2.2"]),
            alias.to_owned(),
            set("x.example.com.", "TXT", 60, &["\"text\""]),
            set("y.example.com.", "A", 60, &["3.3.3.3"]),
        ];
        existing(&server, sets.concat()).await;
        let found = route53(&server).found_at(&zone(), "x.example.com").await.unwrap();
        let expected =
            ["A x.example.com 1.1.1.1", "A x.example.com 2.2.2.2", "AAAA x.example.com alias"];
        assert_eq!(found, expected);
    }

    #[tokio::test]
    async fn an_added_address_leaves_the_others_alone() {
        let server = MockServer::start().await;
        existing(&server, set("x.example.com.", "A", 60, &["1.1.1.1"])).await;
        let (old, new) = (record(RecordKind::A, "1.1.1.1"), record(RecordKind::A, "2.2.2.2"));
        assert!(route53(&server).has(&zone(), &old).await.unwrap());
        route53(&server).add(&zone(), &old).await.unwrap();
        route53(&server).add(&zone(), &new).await.unwrap();
        let batch = change("DELETE", "A", 60, &["1.1.1.1"])
            + &change("CREATE", "A", 60, &["1.1.1.1", "2.2.2.2"]);
        assert_eq!(changes(&server).await, [batch]);

        // Without one it fails if somebody else was faster.
        let server = MockServer::start().await;
        existing(&server, String::new()).await;
        route53(&server).add(&zone(), &new).await.unwrap();
        assert_eq!(changes(&server).await, [change("CREATE", "A", 300, &["2.2.2.2"])]);
    }
}
