//! Microsoft Teams, through a webhook made with the Workflows app.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use serde_json::{Value, json};
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "teams",
        name: "Microsoft Teams",
        label: Label::Experimental,
        fields: &[Field::secret(
            "url",
            "Webhook address",
            "In Teams, open the channel's menu, choose Workflows, pick \"Send webhook alerts to a \
             channel\" and copy the address at the end.",
        )],
        open: |settings| Ok(Box::new(Teams::new(settings)?)),
    }
}

/// Teams takes at most 28 KB. These limits keep a message below that.
const TITLE_BYTES: usize = 300;
const TEXT_BYTES: usize = 8_000;
const LINES: usize = 50;
const FACTS: usize = 10;

struct Teams {
    http: Http,
    url: Url,
}

impl Teams {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self { http: Http::new("Microsoft Teams", &settings)?, url: settings.url("url")? })
    }
}

#[async_trait]
impl Notifier for Teams {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let request = self.http.post(self.url.clone()).json(&message(notice));
        match self.http.send(request).await {
            Err(Error::NotFound { .. }) => Err(self.http.error("found nothing at this address.")),
            result => result.map(drop),
        }
    }
}

/// Text goes into a `RichTextBlock`, which shows every character as it is. A `TextBlock` would read
/// Markdown in it.
fn block(runs: Vec<Value>) -> Value {
    json!({ "type": "RichTextBlock", "inlines": runs })
}

fn run(text: &str) -> Value {
    json!({ "type": "TextRun", "text": text })
}

fn message(notice: &Notice) -> Value {
    let color = match notice.level {
        Level::Info => "Accent",
        Level::Success => "Good",
        Level::Warning => "Warning",
        Level::Error => "Attention",
    };
    let mut body = vec![block(vec![json!({
        "type": "TextRun",
        "text": cut(&notice.title, TITLE_BYTES),
        "weight": "Bolder",
        "size": "Medium",
        "color": color,
    })])];
    let text = cut(&notice.text, TEXT_BYTES);
    // One block for each line, because not every Teams app breaks lines inside one.
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    body.extend(lines.take(LINES).map(|line| block(vec![run(line)])));
    body.extend(notice.facts.iter().take(FACTS).map(|fact| {
        let name = format!("{}: ", cut(&fact.name, 60));
        block(vec![
            json!({ "type": "TextRun", "text": name, "weight": "Bolder" }),
            run(&cut(&fact.value, 200)),
        ])
    }));
    let mut card = json!({
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.2",
        "body": body,
    });
    if let Some(url) = &notice.url {
        card["actions"] =
            json!([{ "type": "Action.OpenUrl", "title": "Open in Podnest", "url": url }]);
    }
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": card,
        }],
    })
}

/// Drops control characters, such as the color codes in log lines, and cuts what is too long.
fn cut(text: &str, max: usize) -> String {
    let mut text: String =
        text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max - '…'.len_utf8()));
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn teams(server: &MockServer) -> Box<dyn Notifier> {
        let url = format!("{}/workflows/hunter2", server.uri());
        open("teams", Settings::from([("url".into(), Secret::from(url))])).unwrap()
    }

    #[tokio::test]
    async fn teams_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/workflows/hunter2"))
            .and(body_json(json!({
                "type": "message",
                "attachments": [{
                    "contentType": "application/vnd.microsoft.card.adaptive",
                    "content": {
                        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                        "type": "AdaptiveCard",
                        "version": "1.2",
                        "body": [
                            { "type": "RichTextBlock", "inlines": [{
                                "type": "TextRun", "text": "my-shop did not deploy",
                                "weight": "Bolder", "size": "Medium", "color": "Attention",
                            }]},
                            { "type": "RichTextBlock", "inlines": [
                                { "type": "TextRun", "text": "Fix <cart> & \"checkout\"" },
                            ]},
                            { "type": "RichTextBlock", "inlines": [
                                { "type": "TextRun", "text": "The app never opened its port." },
                            ]},
                            { "type": "RichTextBlock", "inlines": [
                                { "type": "TextRun", "text": "Branch: ", "weight": "Bolder" },
                                { "type": "TextRun", "text": "main" },
                            ]},
                        ],
                        "actions": [{
                            "type": "Action.OpenUrl", "title": "Open in Podnest",
                            "url": "https://deploy.example.com/deploys/dpl_1",
                        }],
                    },
                }],
            })))
            // What a workflow answers.
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        teams(&server).send(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn teams_explains_a_refusal() {
        for status in [401, 404] {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(&server).await;
            let error = teams(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Microsoft Teams"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[test]
    fn a_long_message_stays_below_what_teams_takes() {
        let mut notice = sample();
        notice.title = "\"".repeat(100_000);
        notice.text = "\"\n".repeat(100_000);
        notice.facts = vec![notice.facts[0].clone(); 100];
        for fact in &mut notice.facts {
            fact.name = "\"".repeat(1_000);
            fact.value = "\"".repeat(1_000);
        }
        assert!(message(&notice).to_string().len() < 28_000);
        notice.text = "é".repeat(100_000);
        assert!(message(&notice).to_string().len() < 28_000);
    }
}
