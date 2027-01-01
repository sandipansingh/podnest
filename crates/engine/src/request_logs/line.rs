//! One line of the log, and what it says about the visitor.

use podnest_actions::areas::request_logs::DAY_MS;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ulid::Ulid;
use uuid::Uuid;

use super::caddy::LOGGER;

#[derive(Debug, Deserialize)]
pub(super) struct Line {
    logger: String,
    /// When the answer was complete, in seconds.
    ts: f64,
    pub status: i64,
    duration: f64,
    pub size: i64,
    pub service: String,
    pub method: String,
    host: String,
    pub path: String,
    pub client: String,
    neighbor: String,
    agent: String,
    accept: String,
    opens: String,
    referrer: String,
    country: String,
    request_id: Uuid,
    #[serde(default)]
    container: String,
    /// The container of an app on several servers, whichever copy answered.
    #[serde(default)]
    shared: Option<String>,
}

impl Line {
    /// Nothing for Caddy's own messages.
    pub fn read(text: &str) -> Option<Self> {
        // Most messages are not about requests, and this is much faster than reading them.
        if !text.contains(LOGGER) {
            return None;
        }
        let mut line =
            serde_json::from_str::<Self>(text).ok().filter(|line| line.logger == LOGGER)?;
        // `%00` in an address becomes a character that PostgreSQL refuses, and one line that cannot
        // be saved would hold up all others.
        for text in [&mut line.path, &mut line.method, &mut line.referrer] {
            if text.contains(char::is_control) {
                *text = text.replace(char::is_control, "\u{FFFD}");
            }
        }
        Some(line)
    }

    pub fn at(&self) -> i64 {
        (self.ts * 1000.0) as i64
    }

    pub fn day(&self) -> i64 {
        self.at().div_euclid(DAY_MS)
    }

    /// The same for the same request, so that reading a line twice counts it once. Newer ones sort
    /// later, like every ID.
    pub fn id(&self) -> String {
        let ulid = Ulid::from_parts(self.at().max(0) as u64, self.request_id.as_u128());
        format!("req_{}", ulid.to_string().to_lowercase())
    }

    pub fn duration_ms(&self) -> i64 {
        (self.duration * 1000.0).round() as i64
    }

    /// The deploy that answered. Empty if none did, such as for a redirect.
    pub fn deploy_id(&self) -> Option<String> {
        // The container of a deploy has its ID as the name, and then comes the network.
        let shared = self.shared.as_deref().filter(|name| !name.is_empty());
        let name = shared.unwrap_or(&self.container).split('.').next().unwrap_or_default();
        name.starts_with("dep_").then(|| name.to_owned())
    }

    /// Whether a person opened a page, and not a program, a picture or a script.
    pub fn is_view(&self) -> bool {
        let page = match &*self.opens {
            // Browsers leave it out without HTTPS, and old ones do not know it.
            "" => self.accept.contains("text/html"),
            opens => opens == "document",
        };
        let answered = (200..300).contains(&self.status) || self.status == 304;
        page && answered && self.method == "GET" && !is_program(&self.agent)
    }

    /// The other site that led here.
    pub fn referrer(&self) -> Option<String> {
        let plain = |host: &str| {
            let host = host.to_lowercase();
            host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
        };
        let from = plain(&self.referrer);
        (!from.is_empty() && from != plain(&self.host)).then_some(from)
    }

    /// Cloudflare tells the country. Without Cloudflare in between, anybody could write there, and
    /// then the visitor is also Caddy's direct neighbor.
    pub fn country(&self) -> Option<String> {
        let real = self.country.len() == 2
            && self.country.bytes().all(|b| b.is_ascii_uppercase())
            && self.country != "XX";
        (real && self.client != self.neighbor).then(|| self.country.clone())
    }

    pub fn browser(&self) -> &'static str {
        // Most of them also say that they are Chrome or Safari, so those come last.
        const NAMES: [(&str, &str); 9] = [
            ("Edg", "Edge"),
            ("OPR/", "Opera"),
            ("SamsungBrowser", "Samsung Internet"),
            ("Firefox", "Firefox"),
            ("FxiOS", "Firefox"),
            ("CriOS", "Chrome"),
            ("Chromium", "Chrome"),
            ("Chrome", "Chrome"),
            ("Safari", "Safari"),
        ];
        let found = NAMES.iter().find(|(part, _)| self.agent.contains(part));
        found.map_or("Other", |(_, name)| name)
    }

    /// Tells visitors of one day and app apart. The address in it was already cut by Caddy.
    pub fn visitor(&self, salt: &str) -> String {
        let mut hash = Sha256::new();
        for part in [salt, &self.service, &self.client, &self.agent] {
            hash.update(part);
            hash.update([0]);
        }
        hash.finalize()[..8].iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

fn is_program(agent: &str) -> bool {
    const PARTS: [&str; 14] = [
        "bot",
        "crawl",
        "spider",
        "slurp",
        "curl",
        "wget",
        "python",
        "headless",
        "monitor",
        "uptime",
        "preview",
        "lighthouse",
        "http-client",
        "facebookexternalhit",
    ];
    let agent = agent.to_lowercase();
    agent.is_empty() || PARTS.iter().any(|part| agent.contains(part))
}

#[cfg(test)]
pub(super) mod tests {
    use serde_json::{Value, json};

    use super::*;

    pub const FIREFOX: &str =
        "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

    /// A page that somebody opened, with these fields in place of the usual ones.
    pub fn text(change: Value) -> String {
        let mut line = json!({
            "level": "info", "ts": 1_798_675_200.25, "logger": LOGGER, "msg": "handled request",
            "duration": 0.0126, "size": 5, "status": 200, "service": "svc_1", "method": "GET",
            "host": "shop.test", "path": "/", "client": "203.0.113.0", "neighbor": "203.0.113.0",
            "agent": FIREFOX, "accept": "text/html", "opens": "document", "referrer": "",
            "country": "", "request_id": Uuid::from_u128(rand()).to_string(),
            "container": "dep_1.podnest-env_1",
        });
        for (key, value) in change.as_object().unwrap() {
            line[key] = value.clone();
        }
        line.to_string()
    }

    fn rand() -> u128 {
        Ulid::from_string(podnest_core::new_id("x").split_once('_').unwrap().1).unwrap().into()
    }

    pub fn line(change: Value) -> Line {
        Line::read(&text(change)).unwrap()
    }

    #[test]
    fn only_lines_of_the_log_are_read() {
        assert!(Line::read(r#"{"level":"info","ts":1.0,"logger":"tls","msg":"hello"}"#).is_none());
        assert!(Line::read(LOGGER).is_none());
        assert!(Line::read(&text(json!({ "logger": "x", "path": LOGGER }))).is_none());
        let line = line(json!({}));
        assert_eq!((line.at(), line.duration_ms()), (1_798_675_200_250, 13));
        assert_eq!(line.deploy_id().unwrap(), "dep_1");
        assert_eq!(podnest_core::created_at_ms(&line.id()), Some(line.at()));
    }

    #[test]
    fn an_app_on_several_servers_is_named_too() {
        let copy = json!({ "container": "127.0.0.1", "shared": "dep_2.podnest-env_1:8080" });
        assert_eq!(line(copy).deploy_id().unwrap(), "dep_2");
        for shared in [json!(null), json!("")] {
            assert_eq!(line(json!({ "shared": shared })).deploy_id().unwrap(), "dep_1");
        }
    }

    #[test]
    fn a_line_always_has_the_same_id_and_later_ones_sort_later() {
        let first = text(json!({}));
        assert_eq!(Line::read(&first).unwrap().id(), Line::read(&first).unwrap().id());
        assert!(line(json!({ "ts": 2.0 })).id() < line(json!({ "ts": 2.001 })).id());
    }

    #[test]
    fn only_a_page_that_a_person_opened_is_a_view() {
        assert!(line(json!({})).is_view());
        assert!(line(json!({ "opens": "", "status": 304 })).is_view());
        for change in [
            json!({ "opens": "image" }),
            json!({ "opens": "", "accept": "*/*" }),
            json!({ "status": 404 }),
            json!({ "status": 302 }),
            json!({ "method": "POST" }),
            json!({ "agent": "" }),
            json!({ "agent": "Mozilla/5.0 (compatible; Googlebot/2.1)" }),
            json!({ "agent": "Podnest/0.1.0 (uptime check)" }),
        ] {
            assert!(!line(change.clone()).is_view(), "{change}");
        }
    }

    #[test]
    fn a_site_does_not_lead_to_itself() {
        let from = |host: &str| line(json!({ "referrer": host })).referrer();
        assert_eq!(from("www.Google.com").unwrap(), "google.com");
        assert_eq!(from("www.shop.test"), None);
        assert_eq!(from(""), None);
    }

    #[test]
    fn a_country_is_believed_only_from_cloudflare() {
        let country = |country: &str, neighbor: &str| {
            line(json!({ "country": country, "neighbor": neighbor })).country()
        };
        assert_eq!(country("IN", "172.18.0.0").unwrap(), "IN");
        assert_eq!(country("IN", "203.0.113.0"), None);
        assert_eq!(country("XX", "172.18.0.0"), None);
        assert_eq!(country("<b", "172.18.0.0"), None);
    }

    #[test]
    fn browsers_that_call_themselves_chrome_are_told_apart() {
        let browser = |agent: &str| line(json!({ "agent": agent })).browser();
        assert_eq!(browser(FIREFOX), "Firefox");
        assert_eq!(browser("Mozilla/5.0 Chrome/140.0 Safari/537.36"), "Chrome");
        assert_eq!(browser("Mozilla/5.0 Chrome/140.0 Safari/537.36 Edg/140.0"), "Edge");
        assert_eq!(browser("Mozilla/5.0 (iPhone) Version/26.0 Mobile Safari/604.1"), "Safari");
        assert_eq!(browser("Lynx"), "Other");
    }

    #[test]
    fn a_visitor_is_another_one_on_another_day_or_in_another_app() {
        let one = line(json!({})).visitor("a");
        assert_eq!(one, line(json!({ "path": "/other" })).visitor("a"));
        assert_ne!(one, line(json!({})).visitor("b"));
        for (key, value) in [("service", "svc_2"), ("client", "198.51.100.0"), ("agent", "x")] {
            assert_ne!(one, line(json!({ key: value })).visitor("a"));
        }
        assert_eq!(one.len(), 16);
    }
}
