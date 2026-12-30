//! AWS CloudWatch Logs, through `PutLogEvents`:
//! <https://docs.aws.amazon.com/AmazonCloudWatchLogs/latest/APIReference/API_PutLogEvents.html>

use std::time::SystemTime;

use async_trait::async_trait;
use podnest_core::{Error, LogLine, Result, Secret, Stream};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::LogSink;
use crate::{Field, Label, Provider, Settings, aws::Signer, http::Http, settings::Read};

// The limits of one `PutLogEvents` request.
const MAX_EVENTS: usize = 10_000;
const MAX_BYTES: usize = 1_048_576;
/// Counted by AWS for every event, on top of its message.
const EVENT_BYTES: usize = 26;
const MAX_SPAN_MS: i64 = 86_400_000;
/// A longer line is cut, so that it fits into a request even if JSON makes it six times longer.
const MAX_LINE: usize = 150_000;

const CONTENT_TYPE: &str = "application/x-amz-json-1.1";

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "cloudwatch",
        name: "AWS CloudWatch",
        label: Label::Experimental,
        fields: &[
            Field::text("region", "Region", "Where the log group is, such as eu-west-1."),
            Field::secret(
                "access_key_id",
                "Access key ID",
                "Of an IAM user that may use logs:PutLogEvents and logs:CreateLogStream.",
            ),
            Field::secret(
                "secret_access_key",
                "Secret access key",
                "Shown by AWS once, when the access key is made.",
            ),
            Field::text("log_group", "Log group", "Make it in CloudWatch first."),
            Field::text(
                "log_stream",
                "Log stream",
                "Empty means podnest. It is made if it is missing.",
            )
            .optional(),
            Field::text("url", "Address", "Only for a private endpoint. Empty means AWS.")
                .optional(),
        ],
        open: |settings| Ok(Box::new(CloudWatch::new(settings)?)),
    }
}

struct CloudWatch {
    http: Http,
    endpoint: Url,
    signer: Signer,
    group: String,
    stream: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    rejected_log_events_info: Option<Value>,
}

impl CloudWatch {
    fn new(mut settings: Settings) -> Result<Self> {
        // Copied keys often bring a space or a new line along.
        for value in settings.values_mut() {
            *value = Secret::from(value.expose().trim());
        }
        let text = |id| settings.need(id).map(|value| value.expose().to_owned());
        let region = text("region")?;
        // It becomes a part of the address.
        if !region.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err(Error::invalid("region", "A region looks like eu-west-1."));
        }
        let mut endpoint = match settings.optional("url") {
            Some(_) => settings.url("url")?,
            None => {
                let domain =
                    if region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
                Url::parse(&format!("https://logs.{region}.{domain}"))
                    .map_err(|_| Error::invalid("region", "A region looks like eu-west-1."))?
            }
        };
        endpoint.set_path("/");
        let stream = settings.optional("log_stream");
        Ok(Self {
            http: Http::new("AWS CloudWatch", &settings)?,
            endpoint,
            signer: Signer {
                access_key_id: settings.need("access_key_id")?,
                secret_access_key: settings.need("secret_access_key")?,
                session_token: None,
                region,
                service: "logs",
            },
            group: text("log_group")?,
            stream: stream.map_or("podnest".into(), |name| name.expose().to_owned()),
        })
    }

    /// Calls one action of the API, signed as AWS wants it.
    fn request(&self, action: &str, body: &Value) -> reqwest::RequestBuilder {
        let body = body.to_string();
        let target = format!("Logs_20140328.{action}");
        let given = [("content-type", CONTENT_TYPE), ("x-amz-target", target.as_str())];
        let now = SystemTime::now();
        self.signer
            .sign(&Method::POST, &self.endpoint, &given, body.as_bytes(), now)
            .into_iter()
            .fold(self.http.post(self.endpoint.clone()), |request, (name, value)| {
                request.header(name, value)
            })
            .body(body)
    }

    async fn put(&self, events: &[Value]) -> Result<()> {
        let body = json!({
            "logGroupName": self.group,
            "logStreamName": self.stream,
            "logEvents": events,
        });
        let answer: Answer = match self.http.json(self.request("PutLogEvents", &body)).await {
            Err(error) if error.public_message().contains("does not exist") => {
                let names = json!({ "logGroupName": self.group, "logStreamName": self.stream });
                // If the group is what is missing, this says so.
                self.http.send(self.request("CreateLogStream", &names)).await?;
                self.http.json(self.request("PutLogEvents", &body)).await?
            }
            answer => answer?,
        };
        match answer.rejected_log_events_info {
            Some(_) => Err(self.http.error(
                "did not take all lines. It refuses lines older than 14 days or than the log \
                 group keeps them, and lines more than 2 hours in the future.",
            )),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl LogSink for CloudWatch {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        // AWS wants the oldest first, and lines of different containers can cross.
        let mut lines: Vec<_> = lines.iter().collect();
        lines.sort_by_key(|line| line.at_ms);
        let mut batch = Vec::new();
        let (mut size, mut first_ms) = (0, 0);
        for line in lines {
            let message = message(line);
            let bytes = message.len() + EVENT_BYTES;
            if !batch.is_empty()
                && (batch.len() == MAX_EVENTS
                    || size + bytes > MAX_BYTES
                    || line.at_ms - first_ms > MAX_SPAN_MS)
            {
                self.put(&batch).await?;
                batch.clear();
                size = 0;
            }
            if batch.is_empty() {
                first_ms = line.at_ms;
            }
            size += bytes;
            batch.push(json!({ "timestamp": line.at_ms, "message": message }));
        }
        if !batch.is_empty() {
            self.put(&batch).await?;
        }
        Ok(())
    }
}

/// JSON, so that CloudWatch Logs Insights finds the fields.
fn message(line: &LogLine) -> String {
    let stream = match line.stream {
        Stream::Out => "out",
        Stream::Err => "err",
        Stream::Podnest => "podnest",
    };
    let text = &line.text[..line.text.floor_char_boundary(MAX_LINE)];
    json!({ "source": line.source, "stream": stream, "message": text }).to_string()
}

#[cfg(test)]
mod tests {
    use podnest_core::Stream;
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    const DAY_MS: i64 = 86_400_000;

    fn cloudwatch(server: &MockServer) -> Box<dyn LogSink> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("region".into(), Secret::from("eu-west-1")),
            ("access_key_id".into(), Secret::from("AKIDEXAMPLE")),
            ("secret_access_key".into(), Secret::from("hunter2")),
            ("log_group".into(), Secret::from("podnest/apps")),
        ]);
        open("cloudwatch", settings).unwrap()
    }

    fn line(at_ms: i64, text: &str) -> LogLine {
        LogLine { at_ms, source: "my-shop".into(), stream: Stream::Out, text: text.into() }
    }

    fn target(name: &str) -> wiremock::matchers::HeaderExactMatcher {
        header("x-amz-target", format!("Logs_20140328.{name}").as_str())
    }

    fn refusal(kind: &str, message: &str) -> ResponseTemplate {
        ResponseTemplate::new(400).set_body_json(json!({ "__type": kind, "message": message }))
    }

    async fn batches(server: &MockServer) -> Vec<Vec<Value>> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .map(|r| r.body_json::<Value>().unwrap()["logEvents"].as_array().unwrap().clone())
            .collect()
    }

    #[tokio::test]
    async fn cloudwatch_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/"))
            .and(target("PutLogEvents"))
            .and(header("content-type", "application/x-amz-json-1.1"))
            .and(header_exists("authorization"))
            .and(header_exists("x-amz-date"))
            .and(body_json(json!({
                "logGroupName": "podnest/apps",
                "logStreamName": "podnest",
                "logEvents": [
                    { "timestamp": 1, "message": r#"{"message":"a","source":"my-shop","stream":"out"}"# },
                    { "timestamp": 2, "message": r#"{"message":"b","source":"my-shop","stream":"out"}"# },
                ],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        // Lines of different containers can arrive out of order, which AWS refuses.
        cloudwatch(&server).send(&[line(2, "b"), line(1, "a")]).await.unwrap();

        // The signature itself is tested in `aws.rs`.
        let request = &server.received_requests().await.unwrap()[0];
        let authorization = request.headers["authorization"].to_str().unwrap();
        assert!(authorization.contains("Credential=AKIDEXAMPLE/"), "{authorization}");
        assert!(authorization.contains("/eu-west-1/logs/aws4_request"), "{authorization}");
        assert!(
            authorization.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-target,"),
            "{authorization}"
        );
    }

    #[tokio::test]
    async fn a_missing_log_stream_is_made() {
        let server = MockServer::start().await;
        Mock::given(target("PutLogEvents"))
            .respond_with(refusal(
                "ResourceNotFoundException",
                "The specified log stream does not exist.",
            ))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(target("CreateLogStream"))
            .and(body_json(json!({ "logGroupName": "podnest/apps", "logStreamName": "podnest" })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(target("PutLogEvents"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        cloudwatch(&server).send(&[line(1, "a")]).await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_log_group_is_explained() {
        let server = MockServer::start().await;
        Mock::given(target("PutLogEvents"))
            .respond_with(refusal(
                "ResourceNotFoundException",
                "The specified log group does not exist.",
            ))
            .mount(&server)
            .await;
        Mock::given(target("CreateLogStream"))
            .respond_with(refusal(
                "ResourceNotFoundException",
                "The specified log group does not exist.",
            ))
            .mount(&server)
            .await;
        let error = cloudwatch(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("log group does not exist"), "{error}");
    }

    #[tokio::test]
    async fn batches_keep_to_the_limits() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        let sink = cloudwatch(&server);
        // At most 10,000 lines.
        sink.send(&(0..10_001).map(|_| line(1, "a")).collect::<Vec<_>>()).await.unwrap();
        // At most 24 hours from the first line to the last.
        sink.send(&[line(1, "a"), line(DAY_MS + 1, "b"), line(DAY_MS + 2, "c")]).await.unwrap();
        // At most 1 MiB, and a very long line is cut, also when JSON makes it six times longer.
        let long: Vec<_> = (0..8).map(|n| line(n, &"a".repeat(600_000))).collect();
        sink.send(&long).await.unwrap();
        sink.send(&[line(1, &"\u{1}".repeat(2_000_000))]).await.unwrap();
        let batches = batches(&server).await;
        let lines: Vec<_> = batches.iter().map(Vec::len).collect();
        assert_eq!(lines, [10_000, 1, 2, 1, 6, 2, 1]);
        for batch in batches {
            let bytes: usize =
                batch.iter().map(|e| e["message"].as_str().unwrap().len() + 26).sum();
            assert!(bytes <= 1_048_576, "{bytes}");
        }
    }

    #[tokio::test]
    async fn lines_that_aws_left_out_are_an_error() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({ "rejectedLogEventsInfo": { "tooOldLogEventEndIndex": 1 } }),
                ),
            )
            .mount(&server)
            .await;
        let error = cloudwatch(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("14 days"), "{error}");
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        cloudwatch(&server).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn cloudwatch_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(refusal("UnrecognizedClientException", "The security token is invalid."))
            .mount(&server)
            .await;
        let error = cloudwatch(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("CloudWatch"), "{error}");
        assert!(error.public_message().contains("token is invalid"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[test]
    fn a_region_cannot_change_the_address() {
        let settings = Settings::from([
            ("region".into(), Secret::from("evil.test/")),
            ("access_key_id".into(), Secret::from("a")),
            ("secret_access_key".into(), Secret::from("b")),
            ("log_group".into(), Secret::from("g")),
        ]);
        let error = open::<dyn LogSink>("cloudwatch", settings).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "region"), "{error}");
    }
}
