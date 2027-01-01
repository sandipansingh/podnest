//! Telegram, through a bot: <https://core.telegram.org/bots/api#sendmessage>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::json;
use url::Url;

use super::{Fact, Level, Notice, Notifier};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "telegram",
        name: "Telegram",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "token",
                "Bot token",
                "Send /newbot to @BotFather in Telegram and copy the token it gives you.",
            ),
            Field::text(
                "chat_id",
                "Chat ID",
                "The number of your chat, group or channel, or @name of a public channel. Add the \
                 bot there first. In a private chat, send the bot a message first.",
            ),
            Field::text(
                "topic_id",
                "Topic ID",
                "Only for a group with topics: the number of the topic to post in.",
            )
            .optional(),
            Field::text(
                "url",
                "Address",
                "Only for your own Telegram bot server. The bot token is sent there. Leave it \
                 empty to use Telegram.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Telegram::new(settings, API)?)),
    }
}

const API: &str = "https://api.telegram.org";

struct Telegram {
    http: Http,
    /// Holds the token.
    url: Url,
    chat_id: Secret,
    topic_id: Option<i64>,
}

impl Telegram {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        let own = settings.optional("url").is_some_and(|url| !url.expose().trim().is_empty());
        let api = if own {
            settings.url("url")?
        } else {
            Url::parse(api).map_err(|error| Error::Internal(error.into()))?
        };
        let bot = format!("bot{}", settings.need("token")?.expose().trim());
        let topic_id = settings
            .optional("topic_id")
            .map(|id| id.expose().trim().parse())
            .transpose()
            .map_err(|_| Error::invalid("topic_id", "The topic ID is a number."))?;
        Ok(Self {
            http: Http::new("Telegram", &settings)?,
            url: join(&api, [bot.as_str(), "sendMessage"])?,
            chat_id: settings.need("chat_id")?,
            topic_id,
        })
    }
}

/// Telegram counts a message in UTF-16 units.
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn cut(text: &str, limit: usize) -> String {
    if length(text) <= limit {
        return text.to_owned();
    }
    let mut used = 1; // for the "…"
    let kept = text.chars().take_while(|c| {
        used += c.len_utf16();
        used <= limit
    });
    kept.chain(['…']).collect()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The message in Telegram's HTML. It shows at most 4096 units.
fn html(notice: &Notice) -> String {
    let sign = match notice.level {
        Level::Info => "ℹ️",
        Level::Success => "✅",
        Level::Warning => "⚠️",
        Level::Error => "🔴",
    };
    let title = cut(&notice.title, 256);
    let facts: Vec<String> = notice
        .facts
        .iter()
        .take(10)
        .map(|Fact { name, value }| format!("{}: {}", cut(name, 64), cut(value, 200)))
        .collect();
    let facts = facts.join("\n");
    // 64 is more than the sign, the empty lines and the link take.
    let text = cut(&notice.text, 4_096 - 64 - length(&title) - length(&facts));

    let mut parts = vec![format!("{sign} <b>{}</b>", escape(&title))];
    parts.extend([text, facts].iter().filter(|part| !part.is_empty()).map(|part| escape(part)));
    if let Some(url) = &notice.url {
        parts.push(format!("<a href=\"{}\">Open in Podnest</a>", escape(url)));
    }
    parts.join("\n\n")
}

#[async_trait]
impl Notifier for Telegram {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let mut body = json!({
            "chat_id": self.chat_id.expose().trim(),
            "text": html(notice),
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true },
        });
        if let Some(topic_id) = self.topic_id {
            body["message_thread_id"] = json!(topic_id);
        }
        match self.http.send(self.http.post(self.url.clone()).json(&body)).await {
            // The method is right, so only the token in the address can be unknown.
            Err(Error::NotFound { .. }) => {
                Err(self.http.error("does not know this bot token. Copy it again from @BotFather."))
            }
            result => result.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn settings(more: &[(&str, &str)]) -> Settings {
        [("token", "123:hunter2"), ("chat_id", "-1001")]
            .iter()
            .chain(more)
            .map(|(id, value)| ((*id).to_owned(), Secret::from(*value)))
            .collect()
    }

    async fn sent(notice: &Notice, more: &[(&str, &str)]) -> Value {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:hunter2/sendMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
            .expect(1)
            .mount(&server)
            .await;
        Telegram::new(settings(more), &server.uri()).unwrap().send(notice).await.unwrap();
        server.received_requests().await.unwrap()[0].body_json().unwrap()
    }

    #[tokio::test]
    async fn telegram_works_against_a_stand_in() {
        assert_eq!(
            sent(&sample(), &[]).await,
            json!({
                "chat_id": "-1001",
                "text": "🔴 <b>my-shop did not deploy</b>\n\n\
                         Fix &lt;cart&gt; &amp; &quot;checkout&quot;\n\
                         The app never opened its port.\n\n\
                         Branch: main\n\n\
                         <a href=\"https://deploy.example.com/deploys/dpl_1\">Open in Podnest</a>",
                "parse_mode": "HTML",
                "link_preview_options": { "is_disabled": true },
            })
        );
    }

    #[tokio::test]
    async fn telegram_sends_to_a_topic() {
        let body = sent(&sample(), &[("topic_id", " 42 ")]).await;
        assert_eq!(body["message_thread_id"], 42);
        let error =
            Telegram::new(settings(&[("topic_id", "news")]), "http://a.test").err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "topic_id"), "{error}");
    }

    #[tokio::test]
    async fn telegram_shortens_what_is_too_long() {
        let mut notice = sample();
        notice.title = "t".repeat(1_000);
        notice.text = "🚀".repeat(10_000);
        notice.facts = vec![Fact { name: "n".repeat(900), value: "v".repeat(9_000) }; 40];
        let body = sent(&notice, &[]).await;
        let text = body["text"].as_str().unwrap();
        // Telegram counts what is shown, so tags and addresses in them do not count.
        let shown = text.replace("<b>", "").replace("</b>", "");
        let shown = shown.split("<a href").next().unwrap();
        assert!(shown.encode_utf16().count() + "Open in Podnest".len() <= 4_096);
        assert!(text.contains("🚀…"));
        assert!(text.ends_with(">Open in Podnest</a>"));
    }

    #[tokio::test]
    async fn telegram_explains_a_refusal() {
        for (status, expected) in
            [(400, "no, ***"), (401, "refused"), (403, "refused"), (404, "bot token")]
        {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status)
                .set_body_json(json!({ "ok": false, "description": "no, 123:hunter2" }));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let telegram = Telegram::new(settings(&[]), &server.uri()).unwrap();
            let error = telegram.send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Telegram"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[tokio::test]
    async fn telegram_can_go_through_an_own_bot_server() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/own/bot123:hunter2/sendMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
            .expect(1)
            .mount(&server)
            .await;
        let own = format!(" {}/own/ ", server.uri());
        let telegram = open::<dyn Notifier>("telegram", settings(&[("url", &own)])).unwrap();
        telegram.send(&sample()).await.unwrap();
    }

    #[test]
    fn telegram_is_used_without_an_own_address() {
        let telegram = Telegram::new(settings(&[("url", "")]), API);
        assert_eq!(telegram.unwrap().url.host_str(), Some("api.telegram.org"));
        let error = Telegram::new(settings(&[("url", "bot.example.com")]), API).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{error}");
    }

    #[test]
    fn telegram_can_be_opened_by_its_id() {
        assert!(open::<dyn Notifier>("telegram", settings(&[])).is_ok());
    }
}
