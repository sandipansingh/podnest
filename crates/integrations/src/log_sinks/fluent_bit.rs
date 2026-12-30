//! A person's own Fluent Bit, through its HTTP input:
//! <https://docs.fluentbit.io/manual/data-pipeline/inputs/http>
//!
//! Podnest does not run Fluent Bit. Where the lines go from there is up to its settings.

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

/// Fluent Bit takes 4 MB at once unless told otherwise. Smaller leaves room for a proxy.
const MAX_BYTES: usize = 1_000_000;
/// A longer line is cut, so that it fits into a request even if JSON makes it six times longer.
const MAX_LINE: usize = 100_000;

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "fluent_bit",
        name: "Fluent Bit",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "Your own Fluent Bit's \"http\" input, such as http://10.0.0.5:9880. Set up its \
                 outputs there.",
            ),
            Field::text("tag", "Tag", "What your Fluent Bit matches on. Empty means podnest.")
                .optional(),
            Field::secret(
                "token",
                "Token",
                "Only if the input, or a proxy in front of it, asks for a bearer token.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(FluentBit::new(settings)?)),
    }
}

struct FluentBit {
    http: Http,
    push: Url,
    token: Option<Secret>,
}

impl FluentBit {
    fn new(settings: Settings) -> Result<Self> {
        let tag = settings.optional("tag");
        let tag = tag.as_ref().map_or("podnest", |tag| tag.expose().trim());
        Ok(Self {
            http: Http::new("Fluent Bit", &settings)?,
            // Fluent Bit takes the tag from the path.
            push: join(&settings.url("url")?, [tag])?,
            token: settings.optional("token"),
        })
    }

    async fn post(&self, records: &[String]) -> Result<()> {
        let mut request = self
            .http
            .post(self.push.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(format!("[{}]", records.join(",")));
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.expose());
        }
        self.http.send(request).await.map(drop)
    }
}

fn record(line: &LogLine) -> String {
    let stream = match line.stream {
        Stream::Out => "out",
        Stream::Err => "err",
        Stream::Podnest => "podnest",
    };
    // Fluent Bit dates a record when it arrives, so the line's own time goes along.
    json!({
        "timestamp_ms": line.at_ms,
        "source": line.source,
        "stream": stream,
        "message": &line.text[..line.text.floor_char_boundary(MAX_LINE)],
    })
    .to_string()
}

#[async_trait]
impl LogSink for FluentBit {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        let mut batch = Vec::new();
        // The two brackets.
        let mut size = 2;
        for record in lines.iter().map(record) {
            if !batch.is_empty() && size + record.len() + 1 > MAX_BYTES {
                self.post(&batch).await?;
                batch.clear();
                size = 2;
            }
            size += record.len() + 1;
            batch.push(record);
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

    fn fluent_bit(server: &MockServer, more: &[(&str, &str)]) -> Box<dyn LogSink> {
        let mut settings = Settings::from([("url".into(), Secret::from(server.uri()))]);
        for (id, value) in more {
            settings.insert((*id).into(), Secret::from(*value));
        }
        open("fluent_bit", settings).unwrap()
    }

    fn line(at_ms: i64, text: &str) -> LogLine {
        LogLine { at_ms, source: "my-shop".into(), stream: Stream::Podnest, text: text.into() }
    }

    #[tokio::test]
    async fn fluent_bit_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/shop.logs"))
            .and(header("authorization", "Bearer hunter2"))
            .and(body_json(json!([
                { "timestamp_ms": 5, "source": "my-shop", "stream": "podnest", "message": "a" },
            ])))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        let sink = fluent_bit(&server, &[("tag", "shop.logs"), ("token", "hunter2")]);
        sink.send(&[line(5, "a")]).await.unwrap();
    }

    #[tokio::test]
    async fn without_a_tag_and_token_the_lines_are_tagged_podnest() {
        let server = MockServer::start().await;
        Mock::given(path("/podnest"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        fluent_bit(&server, &[]).send(&[line(1, "a")]).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(!requests[0].headers.contains_key("authorization"));
    }

    #[tokio::test]
    async fn large_batches_are_split() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(201)).mount(&server).await;
        let lines: Vec<_> = (0..30).map(|n| line(n, &"a".repeat(100_000))).collect();
        fluent_bit(&server, &[]).send(&lines).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(requests.len() > 1);
        assert!(requests.iter().all(|r| r.body.len() <= 1_000_000));
        let count: usize =
            requests.iter().map(|r| r.body_json::<Vec<Value>>().unwrap().len()).sum();
        assert_eq!(count, 30);
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        fluent_bit(&server, &[]).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn fluent_bit_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let sink = fluent_bit(&server, &[("token", "hunter2")]);
        let error = sink.send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("Fluent Bit"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
