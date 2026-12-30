//! Slack, through an incoming webhook: <https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks/>

use async_trait::async_trait;
use podnest_core::{Error, Result};
use serde_json::json;
use url::Url;

use super::{Fact, Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "slack",
        name: "Slack",
        label: Label::Experimental,
        fields: &[Field::secret(
            "url",
            "Webhook address",
            "Create one at api.slack.com/apps: make an app, switch on Incoming Webhooks, and add \
             one for your channel.",
        )],
        open: |settings| Ok(Box::new(Slack::new(settings)?)),
    }
}

struct Slack {
    http: Http,
    url: Url,
}

impl Slack {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self { http: Http::new("Slack", &settings)?, url: settings.url("url")? })
    }
}

/// Cuts to `limit` characters after escaping. `<` would start a link or a mention.
fn escape(text: &str, limit: usize) -> String {
    let pieces: Vec<String> = text
        .chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            c => c.into(),
        })
        .collect();
    if pieces.iter().map(|p| p.chars().count()).sum::<usize>() <= limit {
        return pieces.concat();
    }
    let mut length = 1; // for the "…"
    let kept = pieces.iter().take_while(|piece| {
        length += piece.chars().count();
        length <= limit
    });
    kept.map(String::as_str).chain(["…"]).collect()
}

fn message(notice: &Notice) -> serde_json::Value {
    let color = match notice.level {
        Level::Info => "#2563eb",
        Level::Success => "#16a34a",
        Level::Warning => "#d97706",
        Level::Error => "#d92d20",
    };
    let fields: Vec<_> = notice
        .facts
        .iter()
        .take(10)
        .map(|Fact { name, value }| {
            json!({ "title": escape(name, 150), "value": escape(value, 500), "short": true })
        })
        .collect();
    let mut attachment = json!({
        "color": color,
        // Shown where the attachment cannot be, such as in a phone's notification.
        "fallback": escape(&notice.title, 150),
        "title": escape(&notice.title, 150),
        "text": escape(&notice.text, 3_000),
        "fields": fields,
        // No formatting, so that "*" and "_" in a log line stay as they are.
        "mrkdwn_in": [],
        "ts": notice.at_ms / 1000,
    });
    if let Some(url) = &notice.url {
        attachment["title_link"] = json!(url);
    }
    json!({ "attachments": [attachment] })
}

#[async_trait]
impl Notifier for Slack {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let request = self.http.post(self.url.clone()).json(&message(notice));
        match self.http.send(request).await {
            Err(Error::NotFound { .. }) => Err(self.http.error(
                "found nothing at this address. Check it, or create a new webhook for the channel.",
            )),
            result => result.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use podnest_core::Secret;

    use super::*;
    use crate::{notifications::sample, open};

    fn slack(server: &MockServer) -> Box<dyn Notifier> {
        let url = format!("{}/services/T0/B0/hunter2", server.uri());
        open("slack", Settings::from([("url".into(), Secret::from(url))])).unwrap()
    }

    async fn sent(notice: &Notice) -> Value {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/services/T0/B0/hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .expect(1)
            .mount(&server)
            .await;
        slack(&server).send(notice).await.unwrap();
        server.received_requests().await.unwrap()[0].body_json().unwrap()
    }

    #[tokio::test]
    async fn slack_works_against_a_stand_in() {
        assert_eq!(
            sent(&sample()).await,
            json!({ "attachments": [{
                "color": "#d92d20",
                "fallback": "my-shop did not deploy",
                "title": "my-shop did not deploy",
                "title_link": "https://deploy.example.com/deploys/dpl_1",
                "text": "Fix &lt;cart&gt; &amp; \"checkout\"\nThe app never opened its port.",
                "fields": [{ "title": "Branch", "value": "main", "short": true }],
                "mrkdwn_in": [],
                "ts": 1_798_675_200,
            }]})
        );
    }

    #[tokio::test]
    async fn slack_shortens_what_is_too_long() {
        let mut notice = sample();
        notice.title = "t".repeat(1_000);
        notice.text = "<".repeat(10_000);
        notice.facts = vec![Fact { name: "n".into(), value: "v".repeat(9_000) }; 40];
        notice.url = None;
        let body = sent(&notice).await;
        let attachment = &body["attachments"][0];
        let length = |value: &Value| value.as_str().unwrap().chars().count();
        assert!(length(&attachment["title"]) <= 150);
        assert!(length(&attachment["text"]) <= 3_000);
        // A cut never leaves half of an escaped character.
        assert!(attachment["text"].as_str().unwrap().ends_with("&lt;…"));
        assert_eq!(attachment["fields"].as_array().unwrap().len(), 10);
        assert!(length(&attachment["fields"][0]["value"]) <= 500);
        assert!(attachment.get("title_link").is_none());
    }

    #[tokio::test]
    async fn slack_explains_a_refusal() {
        for (status, answer, expected) in [
            (403, "invalid_token", "refused"),
            (404, "no_service", "nothing at this address"),
            (410, "channel_is_archived", "channel_is_archived"),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_string(answer);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = slack(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Slack"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
