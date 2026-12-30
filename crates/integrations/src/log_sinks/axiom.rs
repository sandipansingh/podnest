//! Axiom: <https://axiom.co/docs/restapi/ingest>

use async_trait::async_trait;
use podnest_core::{LogLine, Result, Secret, Stream};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::LogSink;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

const US: &str = "https://us-east-1.aws.edge.axiom.co";
/// The most events Axiom takes in one request.
const MAX_EVENTS: usize = 10_000;

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "axiom",
        name: "Axiom",
        label: Label::Experimental,
        fields: &[
            Field::text("dataset", "Dataset", "The name of the dataset, which you make in Axiom."),
            Field::secret(
                "api_token",
                "API token",
                "Make one in Axiom under Settings, API tokens, that may ingest into the dataset.",
            ),
            Field::text(
                "url",
                "Address",
                "Empty means US East. For a dataset in Europe, enter \
                 https://eu-central-1.aws.edge.axiom.co.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Axiom::new(settings)?)),
    }
}

struct Axiom {
    http: Http,
    ingest: Url,
    token: Secret,
}

impl Axiom {
    fn new(settings: Settings) -> Result<Self> {
        let base = match settings.optional("url") {
            Some(_) => settings.url("url")?,
            None => Url::parse(US).expect("a constant address"),
        };
        let dataset = settings.need("dataset")?;
        Ok(Self {
            http: Http::new("Axiom", &settings)?,
            ingest: join(&base, ["v1", "ingest", dataset.expose().trim()])?,
            token: settings.need("api_token")?,
        })
    }
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    failed: u64,
}

/// The time as RFC 3339, such as `2026-12-31T23:59:59.999Z`.
fn rfc3339(at_ms: i64) -> String {
    let (days, ms) = (at_ms.div_euclid(86_400_000), at_ms.rem_euclid(86_400_000));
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
    let (hour, minute) = (ms / 3_600_000, ms / 60_000 % 60);
    let (second, milli) = (ms / 1000 % 60, ms % 1000);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

fn event(line: &LogLine) -> Value {
    let stream = match line.stream {
        Stream::Out => "out",
        Stream::Err => "err",
        Stream::Podnest => "podnest",
    };
    json!({
        "_time": rfc3339(line.at_ms),
        "source": line.source,
        "stream": stream,
        "message": line.text,
    })
}

#[async_trait]
impl LogSink for Axiom {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        for batch in lines.chunks(MAX_EVENTS) {
            let events: Vec<_> = batch.iter().map(event).collect();
            let request =
                self.http.post(self.ingest.clone()).bearer_auth(self.token.expose()).json(&events);
            // Axiom answers 200 also when it left some events out.
            let answer: Answer = self.http.json(request).await?;
            if answer.failed > 0 {
                return Err(self.http.error(&format!("did not take {} lines.", answer.failed)));
            }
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

    fn axiom(server: &MockServer) -> Box<dyn LogSink> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("dataset".into(), Secret::from("apps")),
            ("api_token".into(), Secret::from("hunter2")),
        ]);
        open("axiom", settings).unwrap()
    }

    fn line(at_ms: i64, text: &str) -> LogLine {
        LogLine { at_ms, source: "my-shop".into(), stream: Stream::Err, text: text.into() }
    }

    #[tokio::test]
    async fn axiom_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/ingest/apps"))
            .and(header("authorization", "Bearer hunter2"))
            .and(body_json(json!([
                { "_time": "1970-01-01T00:00:00.001Z", "source": "my-shop", "stream": "err", "message": "a" },
                { "_time": "2026-12-31T23:59:59.999Z", "source": "my-shop", "stream": "err", "message": "b" },
            ])))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ingested": 2, "failed": 0 })))
            .expect(1)
            .mount(&server)
            .await;
        axiom(&server).send(&[line(1, "a"), line(1_798_761_599_999, "b")]).await.unwrap();
    }

    #[tokio::test]
    async fn many_lines_go_in_several_requests() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "failed": 0 })))
            .mount(&server)
            .await;
        let lines: Vec<_> = (0..10_001).map(|n| line(n, "a")).collect();
        axiom(&server).send(&lines).await.unwrap();
        let sizes: Vec<_> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| r.body_json::<Vec<Value>>().unwrap().len())
            .collect();
        assert_eq!(sizes, [10_000, 1]);
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        axiom(&server).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn lines_that_axiom_left_out_are_an_error() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "ingested": 0, "failed": 1 })),
            )
            .mount(&server)
            .await;
        let error = axiom(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("Axiom"), "{error}");
    }

    #[tokio::test]
    async fn axiom_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = axiom(&server).send(&[line(1, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("Axiom"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
