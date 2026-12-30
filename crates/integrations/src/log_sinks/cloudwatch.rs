//! AWS CloudWatch Logs, through `PutLogEvents`:
//! <https://docs.aws.amazon.com/AmazonCloudWatchLogs/latest/APIReference/API_PutLogEvents.html>

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use podnest_core::{Clock, Error, LogLine, Result, Secret, Stream, SystemClock};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::{Position, Url};

use super::LogSink;
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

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
    region: String,
    access_key_id: Secret,
    secret_access_key: Secret,
    group: String,
    stream: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    rejected_log_events_info: Option<Value>,
}

impl CloudWatch {
    fn new(settings: Settings) -> Result<Self> {
        let text = |id| settings.need(id).map(|value| value.expose().trim().to_owned());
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
            access_key_id: settings.need("access_key_id")?,
            secret_access_key: settings.need("secret_access_key")?,
            group: text("log_group")?,
            stream: stream.map_or("podnest".into(), |name| name.expose().trim().to_owned()),
            region,
        })
    }

    /// Calls one action of the API, signed as AWS wants it.
    fn request(&self, action: &str, body: &Value) -> reqwest::RequestBuilder {
        let body = body.to_string();
        let host = &self.endpoint[Position::BeforeHost..Position::AfterPort];
        let date = amz_date(SystemClock.now_ms());
        let target = format!("Logs_20140328.{action}");
        // Sorted by name, as the signature wants them.
        let headers = [
            ("content-type", CONTENT_TYPE),
            ("host", host),
            ("x-amz-date", &date),
            ("x-amz-target", &target),
        ];
        let authorization = authorization(
            "POST",
            &headers,
            body.as_bytes(),
            self.access_key_id.expose(),
            &self.secret_access_key,
            &self.region,
            "logs",
        );
        self.http
            .post(self.endpoint.clone())
            .header("content-type", CONTENT_TYPE)
            .header("x-amz-date", date)
            .header("x-amz-target", target)
            .header("authorization", authorization)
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

/// The time as Signature Version 4 writes it, such as `20150830T123600Z`.
fn amz_date(at_ms: i64) -> String {
    let (days, seconds) = (at_ms.div_euclid(MAX_SPAN_MS), at_ms.rem_euclid(MAX_SPAN_MS) / 1000);
    // Howard Hinnant's "civil_from_days": years that start in March, in eras of 400 years.
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 { march_month + 3 } else { march_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The `Authorization` header of AWS Signature Version 4, for the path `/` without a query.
///
/// `headers` are sorted by their lowercase names and include `x-amz-date`.
fn authorization(
    method: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    access_key_id: &str,
    secret_access_key: &Secret,
    region: &str,
    service: &str,
) -> String {
    let date = headers.iter().find(|(name, _)| *name == "x-amz-date").map_or("", |(_, v)| v);
    let day = date.get(..8).unwrap_or_default();
    let names: Vec<_> = headers.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let lines: String = headers.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
    let request = format!("{method}\n/\n\n{lines}\n{names}\n{}", hex::encode(Sha256::digest(body)));
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        hex::encode(Sha256::digest(request.as_bytes()))
    );
    let key = format!("AWS4{}", secret_access_key.expose());
    let key = [day, region, service, "aws4_request"]
        .iter()
        .fold(key.into_bytes(), |key, part| hmac(&key, part));
    let signature = hex::encode(hmac(&key, &to_sign));
    format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={names}, \
         Signature={signature}"
    )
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

    // "get-vanilla" from AWS's test suite for Signature Version 4.
    #[test]
    fn signs_like_aws() {
        let headers = [("host", "example.amazonaws.com"), ("x-amz-date", "20150830T123600Z")];
        let secret = Secret::from("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY");
        let authorization =
            authorization("GET", &headers, b"", "AKIDEXAMPLE", &secret, "us-east-1", "service");
        assert_eq!(
            authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn writes_the_time_as_aws_wants_it() {
        assert_eq!(amz_date(1_440_938_160_000), "20150830T123600Z");
        assert_eq!(amz_date(951_868_799_000), "20000229T235959Z");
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

        // The signature is over what was really sent.
        let request = &server.received_requests().await.unwrap()[0];
        let sent = |name: &str| request.headers[name].to_str().unwrap();
        let headers = ["content-type", "host", "x-amz-date", "x-amz-target"].map(|n| (n, sent(n)));
        let secret = Secret::from("hunter2");
        assert_eq!(
            sent("authorization"),
            authorization(
                "POST",
                &headers,
                &request.body,
                "AKIDEXAMPLE",
                &secret,
                "eu-west-1",
                "logs"
            )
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
