//! Mattermost, through an incoming webhook.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::{Value, json};
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "mattermost",
        name: "Mattermost",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "url",
                "Webhook address",
                "In Mattermost, open Integrations, then Incoming Webhooks, add one and copy its \
                 address.",
            ),
            Field::text(
                "channel",
                "Channel",
                "The channel's name as it is in its address, such as town-square. Leave empty for \
                 the webhook's own channel.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Mattermost::new(settings)?)),
    }
}

/// A post can hold 16383 characters. These limits keep a message well below that.
const TITLE_BYTES: usize = 300;
const TEXT_BYTES: usize = 6_000;
const FACTS: usize = 10;

struct Mattermost {
    http: Http,
    url: Url,
    channel: Option<Secret>,
}

impl Mattermost {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Mattermost", &settings)?,
            url: settings.url("url")?,
            channel: settings.optional("channel"),
        })
    }
}

#[async_trait]
impl Notifier for Mattermost {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let mut message = message(notice);
        if let Some(channel) = &self.channel {
            message["channel"] = channel.expose().trim().into();
        }
        match self.http.send(self.http.post(self.url.clone()).json(&message)).await {
            Err(Error::NotFound { .. }) => {
                Err(self.http.error("found no webhook or channel. Check the address and channel."))
            }
            result => result.map(drop),
        }
    }
}

fn message(notice: &Notice) -> Value {
    let color = match notice.level {
        Level::Info => "#2f81f7",
        Level::Success => "#2da44e",
        Level::Warning => "#d29922",
        Level::Error => "#cf222e",
    };
    let title = cut(&notice.title, TITLE_BYTES);
    let facts: Vec<_> = notice
        .facts
        .iter()
        .take(FACTS)
        .map(|fact| {
            json!({
                "title": escape(&cut(&fact.name, 60)),
                "value": escape(&cut(&fact.value, 200)),
                "short": true,
            })
        })
        .collect();
    let mut attachment = json!({
        "fallback": quiet(&title),
        "color": color,
        "title": escape(&title),
        "fields": facts,
    });
    if !notice.text.is_empty() {
        attachment["text"] = code_block(&cut(&notice.text, TEXT_BYTES)).into();
    }
    if let Some(url) = &notice.url {
        attachment["title_link"] = url.as_str().into();
    }
    json!({ "attachments": [attachment] })
}

/// Stops `@channel` and the like from calling people, with a space that cannot be seen.
fn quiet(text: &str) -> String {
    text.replace('@', "@\u{200b}")
}

/// Shows Markdown, links and mentions as plain characters, on one line.
fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        match c {
            // As entities, because Mattermost also reads `<!channel>` and `<address|name>`.
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '~' | '|' | '#' => escaped.extend(['\\', c]),
            '\n' | '\t' => escaped.push(' '),
            _ => escaped.push(c),
        }
    }
    quiet(&escaped)
}

/// Keeps the lines of a log as they are.
fn code_block(text: &str) -> String {
    // The fence must be longer than any row of backticks in the text.
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}\n{}\n{fence}", quiet(text))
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
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn mattermost(server: &MockServer, channel: &str) -> Box<dyn Notifier> {
        let settings = Settings::from([
            ("url".into(), Secret::from(format!("{}/hooks/hunter2", server.uri()))),
            ("channel".into(), Secret::from(channel)),
        ]);
        open("mattermost", settings).unwrap()
    }

    #[tokio::test]
    async fn mattermost_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/hooks/hunter2"))
            .and(body_json(json!({
                "channel": "deploys",
                "attachments": [{
                    "fallback": "my-shop did not deploy",
                    "color": "#cf222e",
                    "title": "my-shop did not deploy",
                    "title_link": "https://deploy.example.com/deploys/dpl_1",
                    "text": "```\nFix <cart> & \"checkout\"\nThe app never opened its port.\n```",
                    "fields": [{ "title": "Branch", "value": "main", "short": true }],
                }],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .expect(1)
            .mount(&server)
            .await;
        mattermost(&server, "deploys").send(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn mattermost_explains_a_refusal() {
        for status in [400, 404] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status)
                .set_body_json(json!({ "message": "Couldn't find the channel." }));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = mattermost(&server, "").send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Mattermost"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[test]
    fn a_commit_message_cannot_call_people_or_add_links() {
        let mut notice = sample();
        notice.title = "@channel <!here> [click](https://bad.test) **now**".into();
        notice.text = "```\n@all".into();
        let attachment = message(&notice)["attachments"][0].clone();
        assert_eq!(
            attachment["title"],
            "@\u{200b}channel &lt;!here&gt; \\[click\\](https://bad.test) \\*\\*now\\*\\*"
        );
        assert_eq!(attachment["fallback"].as_str().unwrap().matches("@channel").count(), 0);
        // The backticks in the text do not end the block.
        assert_eq!(attachment["text"], "````\n```\n@\u{200b}all\n````");
    }

    #[test]
    fn a_long_message_stays_below_what_mattermost_takes() {
        let mut notice = sample();
        notice.title = "é".repeat(100_000);
        notice.text = "é".repeat(100_000);
        notice.facts = vec![notice.facts[0].clone(); 100];
        assert!(message(&notice).to_string().len() < 16_383);
    }
}
