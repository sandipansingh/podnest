//! OpenTelemetry, as logs over OTLP/HTTP with JSON:
//! <https://opentelemetry.io/docs/specs/otlp/>

use std::collections::BTreeMap;

use async_trait::async_trait;
use http::{HeaderName, HeaderValue, header::AUTHORIZATION};
use podnest_core::{Error, LogLine, Result, Stream};
use serde_json::{Value, json};
use url::Url;

use super::LogSink;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "opentelemetry",
        name: "OpenTelemetry",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "Where it takes OTLP over HTTP, without /v1/logs, such as http://collector:4318.",
            ),
            Field::text(
                "header_name",
                "Header name",
                "Only if it wants a key in a header with another name than Authorization.",
            )
            .optional(),
            Field::secret(
                "header_value",
                "Header value",
                "Only if it wants a key, such as \"Bearer abc123\". Its documentation says which.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(OpenTelemetry::new(settings)?)),
    }
}

struct OpenTelemetry {
    http: Http,
    logs: Url,
    header: Option<(HeaderName, HeaderValue)>,
}

impl OpenTelemetry {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("OpenTelemetry", &settings)?,
            logs: join(&settings.url("url")?, ["v1", "logs"])?,
            header: header(&settings)?,
        })
    }
}

/// The header that signs Podnest in, if one was filled in.
fn header(settings: &Settings) -> Result<Option<(HeaderName, HeaderValue)>> {
    let name = settings.optional("header_name");
    let Some(value) = settings.optional("header_value") else {
        return match name {
            Some(_) => Err(Error::invalid("header_value", "Fill in the value of this header.")),
            None => Ok(None),
        };
    };
    let name = match name {
        Some(name) => HeaderName::from_bytes(name.expose().trim().as_bytes())
            .map_err(|_| Error::invalid("header_name", "A header name has no spaces or colons."))?,
        None => AUTHORIZATION,
    };
    let mut value = HeaderValue::from_str(value.expose().trim()).map_err(|_| {
        Error::invalid("header_value", "This must be one line of plain characters.")
    })?;
    value.set_sensitive(true);
    Ok(Some((name, value)))
}

/// The body of an OTLP request. Each source is one "resource", named by `service.name`.
fn request_body(lines: &[LogLine]) -> Value {
    let mut sources = BTreeMap::<_, Vec<Value>>::new();
    for line in lines {
        // Many apps write ordinary messages to stderr, so no severity is guessed from it.
        let (key, value) = match line.stream {
            Stream::Out => ("log.iostream", "stdout"),
            Stream::Err => ("log.iostream", "stderr"),
            Stream::Podnest => ("podnest.written_by", "podnest"),
        };
        sources.entry(line.source.as_str()).or_default().push(json!({
            // Nanoseconds, as text.
            "timeUnixNano": (i128::from(line.at_ms) * 1_000_000).to_string(),
            "body": { "stringValue": line.text },
            "attributes": [attribute(key, value)],
        }));
    }
    let resources: Vec<_> = sources
        .into_iter()
        .map(|(source, records)| {
            json!({
                "resource": { "attributes": [attribute("service.name", source)] },
                "scopeLogs": [{ "scope": { "name": "podnest" }, "logRecords": records }],
            })
        })
        .collect();
    json!({ "resourceLogs": resources })
}

fn attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

#[async_trait]
impl LogSink for OpenTelemetry {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut request = self.http.post(self.logs.clone()).json(&request_body(lines));
        if let Some((name, value)) = &self.header {
            request = request.header(name, value);
        }
        let answer = self.http.send(request).await?;
        let body = answer.bytes().await.map_err(|error| self.http.failed(error))?;
        if body.is_empty() {
            return Ok(());
        }
        // A web page with status 200 means the address is wrong, not that the lines arrived.
        let answer = serde_json::from_slice::<Value>(&body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| {
                self.http.error("gave an answer that is not OTLP. Check that the address is right.")
            })?;
        // A receiver can answer 200 and still drop lines. The count is a number or text.
        let rejected = &answer["partialSuccess"]["rejectedLogRecords"];
        let rejected = rejected.as_i64().or_else(|| rejected.as_str()?.parse().ok()).unwrap_or(0);
        if rejected > 0 {
            return Err(self.http.error(&format!("did not take {rejected} of the lines.")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::{LogLine, Secret, Stream};
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::super::LogSink;
    use crate::{Settings, open};

    fn settings(url: &str, more: &[(&str, &str)]) -> Settings {
        let mut settings = Settings::from([("url".into(), Secret::from(url))]);
        settings.extend(more.iter().map(|(id, value)| ((*id).into(), Secret::from(*value))));
        settings
    }

    fn sink(url: &str, more: &[(&str, &str)]) -> Box<dyn LogSink> {
        open("opentelemetry", settings(url, more)).unwrap()
    }

    fn line(at_ms: i64, source: &str, stream: Stream, text: &str) -> LogLine {
        LogLine { at_ms, source: source.into(), stream, text: text.into() }
    }

    async fn stand_in(answer: ResponseTemplate) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(answer).mount(&server).await;
        server
    }

    async fn send_one(answer: ResponseTemplate) -> podnest_core::Result<()> {
        let server = stand_in(answer).await;
        sink(&server.uri(), &[]).send(&[line(1, "my-shop", Stream::Out, "a")]).await
    }

    #[tokio::test]
    async fn opentelemetry_works_against_a_stand_in() {
        let server = MockServer::start().await;
        let resource = |source: &str| json!({ "attributes": [{ "key": "service.name", "value": { "stringValue": source } }] });
        let record = |time: &str, text: &str, key: &str, value: &str| {
            json!({
                "timeUnixNano": time,
                "body": { "stringValue": text },
                "attributes": [{ "key": key, "value": { "stringValue": value } }],
            })
        };
        let scope = json!({ "name": "podnest" });
        Mock::given(method("POST"))
            .and(path("/otlp/v1/logs"))
            .and(header("content-type", "application/json"))
            .and(header("x-api-key", "hunter2"))
            .and(body_json(json!({ "resourceLogs": [
                {
                    "resource": resource("database"),
                    "scopeLogs": [{ "scope": scope, "logRecords": [
                        record("2000000", "b", "log.iostream", "stderr"),
                    ]}],
                },
                {
                    "resource": resource("my-shop"),
                    "scopeLogs": [{ "scope": scope, "logRecords": [
                        record("1000000", "a", "log.iostream", "stdout"),
                        record("3000000", "c", "podnest.written_by", "podnest"),
                    ]}],
                },
            ]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "partialSuccess": {} })))
            .expect(1)
            .mount(&server)
            .await;
        let lines = [
            line(1, "my-shop", Stream::Out, "a"),
            line(2, "database", Stream::Err, "b"),
            line(3, "my-shop", Stream::Podnest, "c"),
        ];
        let url = format!("{}/otlp/", server.uri());
        let more = [("header_name", "X-API-Key"), ("header_value", "hunter2")];
        sink(&url, &more).send(&lines).await.unwrap();
    }

    #[tokio::test]
    async fn the_header_is_authorization_unless_named() {
        let server = MockServer::start().await;
        Mock::given(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let sink = sink(&server.uri(), &[("header_value", "Bearer hunter2")]);
        sink.send(&[line(1, "my-shop", Stream::Out, "a")]).await.unwrap();
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        sink(&server.uri(), &[]).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn opentelemetry_explains_a_refusal() {
        let server = stand_in(ResponseTemplate::new(401)).await;
        let sink = sink(&server.uri(), &[("header_value", "hunter2")]);
        let error = sink.send(&[line(1, "my-shop", Stream::Out, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("OpenTelemetry"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn lines_that_were_not_taken_are_an_error() {
        // OTLP allows the count as a number or as text.
        for count in [json!("2"), json!(2)] {
            let body = json!({ "partialSuccess": { "rejectedLogRecords": count } });
            let answer = ResponseTemplate::new(200).set_body_json(body);
            let error = send_one(answer).await.unwrap_err();
            assert!(error.public_message().contains("did not take 2"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_warning_with_nothing_rejected_is_fine() {
        let body: Value = json!({
            "partialSuccess": { "rejectedLogRecords": "0", "errorMessage": "slow down soon" },
        });
        send_one(ResponseTemplate::new(200).set_body_json(body)).await.unwrap();
    }

    #[tokio::test]
    async fn a_web_page_is_not_taken_as_success() {
        let answer = ResponseTemplate::new(200).set_body_string("<html>Welcome</html>");
        let error = send_one(answer).await.unwrap_err();
        assert!(error.public_message().contains("OpenTelemetry"), "{error}");
    }

    #[test]
    fn a_header_that_cannot_be_sent_is_refused_when_saved() {
        for (more, field) in [
            (vec![("header_name", "no spaces"), ("header_value", "hunter2")], "header_name"),
            (vec![("header_value", "hunter2\nx: y")], "header_value"),
            (vec![("header_name", "x-api-key")], "header_value"),
        ] {
            let error = open::<dyn LogSink>("opentelemetry", settings("http://a.test", &more))
                .err()
                .unwrap();
            assert!(
                matches!(&error, podnest_core::Error::Invalid { field: f, .. } if f == field),
                "{error:?}"
            );
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
