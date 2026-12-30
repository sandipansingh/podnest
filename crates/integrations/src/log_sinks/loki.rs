//! Grafana Loki: <https://grafana.com/docs/loki/latest/reference/loki-http-api/>

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{LogLine, Result, Secret, Stream};
use serde_json::json;
use url::Url;

use super::LogSink;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn LogSink> {
        id: "loki",
        name: "Grafana Loki",
        label: Label::Experimental,
        fields: &[
            Field::text("url", "Address", "Without /loki/api, such as https://loki.example.com."),
            Field::text("username", "User name", "For Grafana Cloud, the number of the user.")
                .optional(),
            Field::secret("password", "Password", "For Grafana Cloud, an access token.").optional(),
            Field::text("tenant", "Tenant", "Only if your Loki keeps several tenants apart.")
                .optional(),
        ],
        open: |settings| Ok(Box::new(Loki::new(settings)?)),
    }
}

struct Loki {
    http: Http,
    push: Url,
    username: Option<Secret>,
    password: Option<Secret>,
    tenant: Option<Secret>,
}

impl Loki {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Loki", &settings)?,
            push: join(&settings.url("url")?, ["loki", "api", "v1", "push"])?,
            username: settings.optional("username"),
            password: settings.optional("password"),
            tenant: settings.optional("tenant"),
        })
    }
}

#[async_trait]
impl LogSink for Loki {
    async fn send(&self, lines: &[LogLine]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut streams = BTreeMap::<_, Vec<[String; 2]>>::new();
        for line in lines {
            let stream = match line.stream {
                Stream::Out => "out",
                Stream::Err => "err",
                Stream::Podnest => "podnest",
            };
            // Loki wants nanoseconds, as text.
            let at = (i128::from(line.at_ms) * 1_000_000).to_string();
            streams.entry((&line.source, stream)).or_default().push([at, line.text.clone()]);
        }
        let streams: Vec<_> = streams
            .into_iter()
            .map(|((source, stream), values)| {
                let labels = json!({ "job": "podnest", "source": source, "stream": stream });
                json!({ "stream": labels, "values": values })
            })
            .collect();
        let mut request = self.http.post(self.push.clone()).json(&json!({ "streams": streams }));
        if let Some(username) = &self.username {
            request =
                request.basic_auth(username.expose(), self.password.as_ref().map(Secret::expose));
        }
        if let Some(tenant) = &self.tenant {
            request = request.header("x-scope-orgid", tenant.expose());
        }
        self.http.send(request).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Stream;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn loki(server: &MockServer) -> Box<dyn LogSink> {
        let settings = Settings::from([
            ("url".into(), Secret::from(format!("{}/logs/", server.uri()))),
            ("username".into(), Secret::from("me")),
            ("password".into(), Secret::from("hunter2")),
            ("tenant".into(), Secret::from("team")),
        ]);
        open("loki", settings).unwrap()
    }

    fn line(at_ms: i64, stream: Stream, text: &str) -> LogLine {
        LogLine { at_ms, source: "my-shop".into(), stream, text: text.into() }
    }

    #[tokio::test]
    async fn loki_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/logs/loki/api/v1/push"))
            .and(basic_auth("me", "hunter2"))
            .and(header("x-scope-orgid", "team"))
            .and(body_json(json!({ "streams": [
                {
                    "stream": { "job": "podnest", "source": "my-shop", "stream": "err" },
                    "values": [["2000000", "b"]],
                },
                {
                    "stream": { "job": "podnest", "source": "my-shop", "stream": "out" },
                    "values": [["1000000", "a"], ["3000000", "c"]],
                },
            ]})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let lines =
            [line(1, Stream::Out, "a"), line(2, Stream::Err, "b"), line(3, Stream::Out, "c")];
        loki(&server).send(&lines).await.unwrap();
    }

    #[tokio::test]
    async fn no_lines_send_nothing() {
        let server = MockServer::start().await;
        loki(&server).send(&[]).await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn loki_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = loki(&server).send(&[line(1, Stream::Out, "a")]).await.unwrap_err();
        assert!(error.public_message().contains("Loki"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
