//! New Relic, through its Log API: <https://docs.newrelic.com/docs/logs/log-api/introduction-log-api/>

use async_trait::async_trait;
use podnest_core::{LogLine, Result, Secret, Stream};
use reqwest::header::CONTENT_TYPE;
use serde_json::json;
use url::Url;

use super::LogSink;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

const US: &str = "https://log-api.newrelic.com";
/// New Relic takes 1 MB (10^6 bytes) in one request.
const MAX_BYTES: usize = 1_000_000;
/// A longer line is cut, so that it fits into a request even if JSON makes it six times longer.
const MAX_LINE: usize = 100_000;

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "new_relic",
        name: "New Relic",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "license_key",
                "License key",
                "In New Relic under API keys, the key of the type \"INGEST - LICENSE\".",
            ),
            Field::text(
                "url",
                "Address",
                "Empty means US accounts. For an account in Europe, enter \
                 https://log-api.eu.newrelic.com.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(NewRelic::new(settings)?)),
    }
}

struct NewRelic {
    http: Http,
    push: Url,
    key: Secret,
}

impl NewRelic {
    fn new(settings: Settings) -> Result<Self> {
        let base = match settings.optional("url") {
            Some(_) => settings.url("url")?,
            None => Url::parse(US).expect("a constant address"),
        };
        Ok(Self {
            http: Http::new("New Relic", &settings)?,
            push: join(&base, ["log", "v1"])?,
            key: settings.need("license_key")?,
        })
    }

    async fn post(&self, logs: &[String]) -> Result<()> {
        let request = self
            .http
            .post(self.push.clone())
            .header("api-key", self.key.expose())
            .header(CONTENT_TYPE, "application/json")
            .body(format!(r#"[{{"logs":[{}]}}]"#, logs.join(",")));
        self.http.send(request).await.map(drop)
    }
}

fn entry(line: &LogLine) -> String {
    let stream = match line.stream {
        Stream::Out => "out",
        Stream::Err => "err",
        Stream::Podnest => "podnest",
    };
    json!({
        "timestamp": line.at_ms,
        "message": &line.text[..line.text.floor_char_boundary(MAX_LINE)],
        "attributes": { "source": line.source, "stream": stream },
    })
    .to_string()
}

#[async_trait]
impl LogSink for NewRelic {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        // What surrounds the entries.
        const EMPTY: usize = r#"[{"logs":[]}]"#.len();
        let mut batch = Vec::new();
        let mut size = EMPTY;
        for entry in lines.iter().map(entry) {
            if !batch.is_empty() && size + entry.len() + 1 > MAX_BYTES {
                self.post(&batch).await?;
                batch.clear();
                size = EMPTY;
            }
            size += entry.len() + 1;
            batch.push(entry);
        }
        if !batch.is_empty() {
            self.post(&batch).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Stream;
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn new_relic(server: &MockServer) -> Box<dyn LogSink> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("license_key".into(), Secret::from("hunter2")),
        ]);
        open("new_relic", settings).unwrap()
    }

    fn line(at_ms: i64, text: &str) -> LogLine {
        LogLine { at_ms, source: "my-shop".into(), stream: Stream::Out, text: text.into() }
    }

    #[tokio::test]
    async fn new_relic_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/log/v1"))
            .and(header("api-key", "hunter2"))
            .and(body_json(json!([{ "logs": [
                { "timestamp": 5, "message": "a", "attributes": { "source": "my-shop", "stream": "out" } },
            ]}])))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        new_relic(&server).send(&[line(5, "a")]).await.unwrap();
    }

    #[tokio::test]
    async fn no_request_is_larger_than_new_relic_takes() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(202)).mount(&server).await;
        // Each of these characters takes six bytes in JSON.
        let huge = "\u{1}".repeat(2_000_000);
        let mut lines: Vec<_> = (0..30).map(|n| line(n, &"a".repeat(100_000))).collect();
        lines.push(line(30, &huge));
        new_relic(&server).send(&lines).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(requests.len() > 1);
        let mut at = Vec::new();
        for request in &requests {
            assert!(request.body.len() <= 1_000_000, "{}", request.body.len());
            let body: Value = request.body_json().unwrap();
            at.extend(
                body[0]["logs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|l| l["timestamp"].as_i64().unwrap()),
            );
        }
        assert_eq!(at, (0..31).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        new_relic(&server).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn new_relic_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = new_relic(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("New Relic"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
