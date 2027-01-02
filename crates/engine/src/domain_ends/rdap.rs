//! Asks the registries with RDAP, the public protocol that replaced WHOIS (RFC 9082 and 9083). IANA
//! keeps the list of who answers for which ending (RFC 9224).

use std::{collections::HashMap, time::Duration};

use async_trait::async_trait;
use podnest_core::{OrInternal, Result};
use reqwest::{Client, StatusCode, redirect::Policy};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const LIST: &str = "https://data.iana.org/rdap/dns.json";
/// The list has about 70 KB, and an answer a few.
const MOST: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    Ends(i64),
    NotRegistered,
    /// It does not tell, or nobody answers for this ending.
    Nothing,
    /// It is away, or asks for less questions.
    NoAnswer,
}

/// Who knows when a name ends.
#[async_trait]
pub trait Registries: Send + Sync {
    async fn ask(&self, name: &str) -> Said;
}

/// The real ones. It lives for one round only, so it takes no memory in between.
pub struct Rdap {
    client: Client,
    /// The address for each ending.
    who: HashMap<String, String>,
}

impl Rdap {
    /// `None` if the list cannot be read now.
    pub async fn open() -> Result<Option<Self>> {
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            // A registry must not lead into this network.
            .redirect(Policy::none())
            .https_only(true)
            .build()
            .internal()?;
        let Some((StatusCode::OK, list)) = read(&client, LIST).await else { return Ok(None) };
        Ok(Some(Self { client, who: who(&list) }))
    }
}

#[async_trait]
impl Registries for Rdap {
    async fn ask(&self, name: &str) -> Said {
        let ending = name.rsplit('.').next().unwrap_or_default();
        let Some(base) = self.who.get(ending) else { return Said::Nothing };
        match read(&self.client, &format!("{base}domain/{name}")).await {
            Some((StatusCode::OK, answer)) => ends(&answer).map_or(Said::Nothing, Said::Ends),
            Some((StatusCode::NOT_FOUND, _)) => Said::NotRegistered,
            // Some say so about an ending that is sold in parts.
            Some((StatusCode::BAD_REQUEST, _)) => Said::Nothing,
            _ => Said::NoAnswer,
        }
    }
}

/// The body only counts if the answer is good. Some registries send none with a 404, or break off.
async fn read(client: &Client, url: &str) -> Option<(StatusCode, Value)> {
    let mut answer = client.get(url).send().await.ok()?;
    let (status, mut bytes) = (answer.status(), Vec::new());
    if status != StatusCode::OK {
        return Some((status, Value::Null));
    }
    while let Some(part) = answer.chunk().await.ok()? {
        if bytes.len() + part.len() > MOST {
            return None;
        }
        bytes.extend_from_slice(&part);
    }
    Some((status, serde_json::from_slice(&bytes).unwrap_or_default()))
}

/// From IANA's list: `{"services": [[["com", "net"], ["https://rdap.example/"]]]}`.
fn who(list: &Value) -> HashMap<String, String> {
    let mut who = HashMap::new();
    for service in list["services"].as_array().into_iter().flatten() {
        let urls = service[1].as_array().into_iter().flatten().filter_map(Value::as_str);
        let Some(url) = urls.into_iter().find(|url| url.starts_with("https://")) else { continue };
        let url = format!("{}/", url.trim_end_matches('/'));
        for ending in service[0].as_array().into_iter().flatten().filter_map(Value::as_str) {
            who.insert(ending.to_ascii_lowercase(), url.clone());
        }
    }
    who
}

fn ends(answer: &Value) -> Option<i64> {
    let events = answer["events"].as_array()?;
    let event = events.iter().find(|event| event["eventAction"] == "expiration")?;
    let at = OffsetDateTime::parse(event["eventDate"].as_str()?, &Rfc3339).ok()?;
    Some(at.unix_timestamp() * 1000)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_list_and_the_answers_are_read() {
        let who = who(&json!({ "services": [
            [["com", "NET"], ["http://plain.example/", "https://rdap.example/com/v1"]],
            [["old"], ["http://only-plain.example/"]],
        ]}));
        assert_eq!(who["net"], "https://rdap.example/com/v1/");
        assert!(!who.contains_key("old"));

        let answer = json!({ "events": [
            { "eventAction": "registration", "eventDate": "2007-10-09T18:20:50Z" },
            { "eventAction": "expiration", "eventDate": "2028-10-09T18:20:50Z" },
        ]});
        assert_eq!(ends(&answer), Some(1_854_728_450_000));
        assert_eq!(ends(&json!({ "events": [] })), None);
        assert_eq!(ends(&json!({ "events": [{ "eventAction": "expiration" }] })), None);
        assert_eq!(ends(&Value::Null), None);
    }

    #[tokio::test]
    #[ignore = "asks the real registries"]
    async fn real_registries_answer() {
        let real = Rdap::open().await.unwrap().unwrap();
        for name in ["example.com", "github.com", "co.uk", "bbc.co.uk", "debian.org", "denic.de"] {
            println!("{name}: {:?}", real.ask(name).await);
        }
        assert!(matches!(real.ask("github.com").await, Said::Ends(_)));
        let nobody = "podnest-nobody-has-this-name-4711.com";
        assert_eq!(real.ask(nobody).await, Said::NotRegistered);
    }
}
