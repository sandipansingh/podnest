//! ntfy, publishing as JSON: <https://docs.ntfy.sh/publish/#publish-as-json>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::json;
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

/// Longer messages become a file attachment, and longer titles are refused.
const MESSAGE_BYTES: usize = 4096;
const TITLE_CHARS: usize = 250;

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "ntfy",
        name: "ntfy",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Server address",
                "Only for your own ntfy server. Leave empty to use https://ntfy.sh.",
            )
            .optional(),
            // Secret, because whoever knows the name of a public topic can read it.
            Field::secret(
                "topic",
                "Topic",
                "The topic you subscribed to in the ntfy app. Pick a name that is hard to guess.",
            ),
            Field::secret(
                "token",
                "Access token",
                "Only if the topic is protected. Create one in the ntfy web app under Account.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Ntfy::new(settings)?)),
    }
}

struct Ntfy {
    http: Http,
    url: Url,
    topic: Secret,
    token: Option<Secret>,
}

impl Ntfy {
    fn new(mut settings: Settings) -> Result<Self> {
        settings.entry("url".into()).or_insert_with(|| "https://ntfy.sh".into());
        // Read the address before `Http` gets it, so that ntfy.sh is never hidden in its errors.
        let url = settings.url("url")?;
        let topic = settings.need("topic")?;
        let token = settings.optional("token");
        settings.remove("url");
        Ok(Self { http: Http::new("ntfy", &settings)?, url, topic, token })
    }
}

#[async_trait]
impl Notifier for Ntfy {
    async fn send(&self, notice: &Notice) -> Result<()> {
        // 3 is the usual priority and 5 the highest. A tag like these is shown as an emoji.
        let (priority, tag) = match notice.level {
            Level::Info => (3, "information_source"),
            Level::Success => (3, "white_check_mark"),
            Level::Warning => (4, "warning"),
            Level::Error => (5, "rotating_light"),
        };
        let mut body = json!({
            "topic": self.topic.expose(),
            "title": cut(&notice.title, TITLE_CHARS),
            "message": cut_bytes(&message(notice), MESSAGE_BYTES),
            "priority": priority,
            "tags": [tag],
        });
        if let Some(url) = &notice.url {
            body["click"] = json!(url);
        }
        let mut request = self.http.post(self.url.clone()).json(&body);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.expose());
        }
        match self.http.send(request).await {
            Err(Error::NotFound { .. }) => Err(self.http.error("found nothing at this address.")),
            result => result.map(drop),
        }
    }
}

/// The details, then the text, so that cutting a long one keeps the details.
fn message(notice: &Notice) -> String {
    let facts: Vec<_> =
        notice.facts.iter().map(|fact| format!("{}: {}", fact.name, fact.value)).collect();
    let parts = [facts.join("\n"), notice.text.clone()];
    let message: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    if message.is_empty() { notice.title.clone() } else { message.join("\n\n") }
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

fn cut_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(max - '…'.len_utf8());
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn ntfy(server: &MockServer) -> Box<dyn Notifier> {
        let settings = Settings::from([
            ("url".into(), Secret::from(format!("{}/push/", server.uri()))),
            ("topic".into(), Secret::from("hidden-topic")),
            ("token".into(), Secret::from("tk_hunter2")),
        ]);
        open("ntfy", settings).unwrap()
    }

    async fn accepting() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/push/"))
            .and(header("authorization", "Bearer tk_hunter2"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        server
    }

    async fn sent(server: &MockServer) -> Value {
        server.received_requests().await.unwrap()[0].body_json().unwrap()
    }

    #[tokio::test]
    async fn ntfy_works_against_a_stand_in() {
        let server = accepting().await;
        ntfy(&server).send(&sample()).await.unwrap();
        assert_eq!(
            sent(&server).await,
            json!({
                "topic": "hidden-topic",
                "title": "my-shop did not deploy",
                "message": "Branch: main\n\nFix <cart> & \"checkout\"\nThe app never opened its port.",
                "priority": 5,
                "tags": ["rotating_light"],
                "click": "https://deploy.example.com/deploys/dpl_1",
            })
        );
    }

    #[tokio::test]
    async fn a_long_notice_is_cut_to_what_ntfy_takes() {
        let server = accepting().await;
        let mut notice = sample();
        notice.title = "ä".repeat(2_000);
        notice.text = "ä".repeat(5_000);
        notice.url = None;
        ntfy(&server).send(&notice).await.unwrap();
        let body = sent(&server).await;
        let message = body["message"].as_str().unwrap();
        assert!(message.len() <= 4096 && message.ends_with('…'), "{}", message.len());
        assert_eq!(body["title"].as_str().unwrap().chars().count(), 250);
        assert_eq!(body.get("click"), None);
    }

    #[tokio::test]
    async fn a_notice_without_text_sends_its_title() {
        let server = accepting().await;
        let mut notice = sample();
        notice.text.clear();
        notice.facts.clear();
        ntfy(&server).send(&notice).await.unwrap();
        assert_eq!(sent(&server).await["message"], "my-shop did not deploy");
    }

    #[tokio::test]
    async fn ntfy_explains_a_refusal() {
        for status in [403, 404, 429] {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(&server).await;
            let error = ntfy(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("ntfy"), "{error}");
            let all = format!("{error:?}");
            assert!(!all.contains("hunter2") && !all.contains("hidden-topic"), "{all}");
        }
    }

    #[test]
    fn only_the_topic_is_needed_for_ntfy_sh() {
        let settings = Settings::from([("topic".into(), Secret::from("hidden-topic"))]);
        assert_eq!(Ntfy::new(settings).unwrap().url.as_str(), "https://ntfy.sh/");
    }
}
