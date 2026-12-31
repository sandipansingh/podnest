//! Discord, through a channel's webhook:
//! <https://discord.com/developers/docs/resources/webhook#execute-webhook>

use async_trait::async_trait;
use podnest_core::{Error, Result};
use serde_json::json;
use url::Url;

use super::{Fact, Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "discord",
        name: "Discord",
        label: Label::Experimental,
        fields: &[Field::secret(
            "url",
            "Webhook address",
            "In Discord, open the channel's settings, then Integrations, Webhooks, New Webhook, \
             and copy its address.",
        )],
        open: |settings| Ok(Box::new(Discord::new(settings)?)),
    }
}

struct Discord {
    http: Http,
    url: Url,
}

impl Discord {
    fn new(settings: Settings) -> Result<Self> {
        let mut url = settings.url("url")?;
        // Without it Discord accepts a message that it then cannot save, and says nothing.
        url.query_pairs_mut().append_pair("wait", "true");
        Ok(Self { http: Http::new("Discord", &settings)?, url })
    }
}

/// Stops Discord from reading formatting, links and mentions into a text. An address is left as it
/// is, because a backslash would break it.
fn escape(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            if word.starts_with("https://") || word.starts_with("http://") {
                return word.to_owned();
            }
            word.chars()
                .flat_map(|c| {
                    let special = "\\`*_~|<>[]()#-".contains(c);
                    special.then_some('\\').into_iter().chain([c])
                })
                .collect()
        })
        .collect()
}

/// Escapes and cuts to `limit` characters.
fn fit(text: &str, limit: usize) -> String {
    let escaped = escape(text.trim());
    if escaped.chars().count() <= limit {
        return escaped;
    }
    let mut cut: String = escaped.chars().take(limit - 1).collect();
    // An odd number of backslashes at the end means that the last one lost its character.
    if (cut.len() - cut.trim_end_matches('\\').len()) % 2 == 1 {
        cut.pop();
    }
    cut + "…"
}

fn message(notice: &Notice) -> serde_json::Value {
    let color = match notice.level {
        Level::Info => 0x25_63_eb,
        Level::Success => 0x16_a3_4a,
        Level::Warning => 0xd9_77_06,
        Level::Error => 0xd9_2d_20,
    };
    let title = fit(&notice.title, 256);
    let text = fit(&notice.text, 4_096);
    // All texts of an embed may have 6000 characters together.
    let mut room = 6_000 - title.chars().count() - text.chars().count();
    let mut fields = Vec::new();
    for Fact { name, value } in &notice.facts {
        let (name, value) = (fit(name, 256), fit(value, 1_024));
        // Discord refuses the whole message for one empty field.
        if name.is_empty() || value.is_empty() {
            continue;
        }
        let length = name.chars().count() + value.chars().count();
        if fields.len() == 25 || length > room {
            break;
        }
        room -= length;
        fields.push(json!({ "name": name, "value": value, "inline": true }));
    }
    let mut embed = json!({ "color": color, "title": title, "fields": fields });
    if !text.is_empty() {
        embed["description"] = json!(text);
    }
    if let Some(url) = &notice.url {
        embed["url"] = json!(url);
    }
    // A commit message with "@everyone" in it must not ping anybody.
    json!({ "embeds": [embed], "allowed_mentions": { "parse": [] } })
}

#[async_trait]
impl Notifier for Discord {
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

    fn discord(server: &MockServer) -> Box<dyn Notifier> {
        // A webhook for a thread has a query of its own, which must stay.
        let url = format!("{}/api/webhooks/1/hunter2?thread_id=7", server.uri());
        open("discord", Settings::from([("url".into(), Secret::from(url))])).unwrap()
    }

    async fn sent(notice: &Notice) -> Value {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/webhooks/1/hunter2"))
            .and(query_param("thread_id", "7"))
            .and(query_param("wait", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "1" })))
            .expect(1)
            .mount(&server)
            .await;
        discord(&server).send(notice).await.unwrap();
        server.received_requests().await.unwrap()[0].body_json().unwrap()
    }

    #[tokio::test]
    async fn discord_works_against_a_stand_in() {
        assert_eq!(
            sent(&sample()).await,
            json!({
                "embeds": [{
                    "color": 0xd9_2d_20,
                    "title": "my\\-shop did not deploy",
                    "url": "https://deploy.example.com/deploys/dpl_1",
                    "description": "Fix \\<cart\\> & \"checkout\"\nThe app never opened its port.",
                    "fields": [{ "name": "Branch", "value": "main", "inline": true }],
                }],
                "allowed_mentions": { "parse": [] },
            })
        );
    }

    #[test]
    fn markdown_is_escaped_but_addresses_stay_whole() {
        assert_eq!(escape("*a* _b_ [c](d) @everyone"), "\\*a\\* \\_b\\_ \\[c\\]\\(d\\) @everyone");
        assert_eq!(
            escape("see https://a.test/x_y_z\n# no_heading"),
            "see https://a.test/x_y_z\n\\# no\\_heading"
        );
    }

    #[tokio::test]
    async fn discord_shortens_what_is_too_long() {
        let mut notice = sample();
        notice.title = "t".repeat(1_000);
        notice.text = "*".repeat(10_000);
        notice.facts = vec![Fact { name: "n".repeat(900), value: "v".repeat(9_000) }; 40];
        notice.url = None;
        let body = sent(&notice).await;
        let embed = &body["embeds"][0];
        let length = |value: &Value| value.as_str().unwrap().chars().count();
        assert!(length(&embed["title"]) <= 256);
        assert!(length(&embed["description"]) <= 4_096);
        // A cut never leaves a backslash without its character.
        assert!(embed["description"].as_str().unwrap().ends_with("\\*…"));
        let mut total = length(&embed["title"]) + length(&embed["description"]);
        let fields = embed["fields"].as_array().unwrap();
        assert!(!fields.is_empty() && fields.len() <= 25);
        for field in fields {
            assert!(length(&field["name"]) <= 256 && length(&field["value"]) <= 1_024);
            total += length(&field["name"]) + length(&field["value"]);
        }
        assert!(total <= 6_000, "{total}");
    }

    #[tokio::test]
    async fn discord_leaves_out_what_is_empty() {
        let mut notice = sample();
        notice.text = String::new();
        notice.facts = vec![Fact { name: "Branch".into(), value: " ".into() }];
        let body = sent(&notice).await;
        assert!(body["embeds"][0].get("description").is_none());
        assert_eq!(body["embeds"][0]["fields"], json!([]));
    }

    #[tokio::test]
    async fn discord_explains_a_refusal() {
        for (status, answer, expected) in [
            (400, json!({ "message": "Invalid Form Body", "code": 50035 }), "Invalid Form Body"),
            (401, json!({ "message": "Invalid Webhook Token" }), "refused"),
            (404, json!({ "message": "Unknown Webhook" }), "nothing at this address"),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_json(answer);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = discord(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Discord"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
