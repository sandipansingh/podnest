//! Lark, and Feishu in China, through a group's custom bot.

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use podnest_core::{Error, OrInternal, Result, Secret};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "lark",
        name: "Lark",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "url",
                "Webhook address",
                "In the group's settings, open Bots, add a Custom Bot and copy its address. A \
                 Feishu address works too.",
            ),
            Field::secret(
                "signing_secret",
                "Signing secret",
                "Only if you switched on signature verification for the bot: the secret it shows.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Lark::new(settings)?)),
    }
}

/// Lark takes at most 20 KB. These limits keep a message below that.
const TITLE_BYTES: usize = 300;
const TEXT_BYTES: usize = 6_000;
const FACTS: usize = 10;

struct Lark {
    http: Http,
    url: Url,
    signing_secret: Option<Secret>,
}

impl Lark {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Lark", &settings)?,
            url: settings.url("url")?,
            signing_secret: settings.optional("signing_secret"),
        })
    }
}

/// Lark answers 200 also when it refuses, and says so in `code`.
#[derive(Deserialize)]
struct Answer {
    code: i64,
}

#[async_trait]
impl Notifier for Lark {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let mut message = message(notice);
        if let Some(secret) = &self.signing_secret {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).internal()?.as_secs();
            message["timestamp"] = now.to_string().into();
            message["sign"] = sign(secret, now).into();
        }
        let request = self.http.post(self.url.clone()).json(&message);
        let answer: Answer = match self.http.json(request).await {
            Err(Error::NotFound { .. }) => {
                return Err(self.http.error("found nothing at this address."));
            }
            result => result?,
        };
        // Lark's own words are not passed on, because its codes say more.
        match answer.code {
            0 => Ok(()),
            19021 => Err(self
                .http
                .error("refused the signature. Check the signing secret and this server's clock.")),
            19022 => Err(self.http.error("does not allow this server's IP address.")),
            19024 => Err(self.http.error(
                "wants a keyword that the message does not have. Use a signing secret instead.",
            )),
            11232 => Err(self.http.error("wants fewer requests. Try again later.")),
            code => Err(self.http.error(&format!(
                "refused the message with the code {code}. Check the webhook address."
            ))),
        }
    }
}

/// Lark's signature: HMAC-SHA256 of nothing, with the time and the secret as the key.
fn sign(secret: &Secret, timestamp: u64) -> String {
    let key = format!("{timestamp}\n{}", secret.expose());
    let mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC takes any key");
    BASE64_STANDARD.encode(mac.finalize().into_bytes())
}

/// Lark shows `plain_text` as it is, so that a message cannot call people or add links.
fn plain(text: &str) -> Value {
    json!({ "tag": "plain_text", "content": text })
}

fn message(notice: &Notice) -> Value {
    let color = match notice.level {
        Level::Info => "blue",
        Level::Success => "green",
        Level::Warning => "orange",
        Level::Error => "red",
    };
    let mut elements = Vec::new();
    if !notice.text.is_empty() {
        elements.push(json!({ "tag": "div", "text": plain(&cut(&notice.text, TEXT_BYTES)) }));
    }
    if !notice.facts.is_empty() {
        let fields: Vec<_> = notice
            .facts
            .iter()
            .take(FACTS)
            .map(|fact| {
                let text = format!("{}\n{}", cut(&fact.name, 60), cut(&fact.value, 200));
                json!({ "is_short": true, "text": plain(&text) })
            })
            .collect();
        elements.push(json!({ "tag": "div", "fields": fields }));
    }
    if let Some(url) = &notice.url {
        elements.push(json!({
            "tag": "action",
            "actions": [{
                "tag": "button",
                "text": plain("Open in Podnest"),
                "type": "primary",
                "url": url,
            }],
        }));
    }
    json!({
        "msg_type": "interactive",
        "card": {
            "config": { "wide_screen_mode": true },
            "header": { "template": color, "title": plain(&cut(&notice.title, TITLE_BYTES)) },
            "elements": elements,
        },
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
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn lark(server: &MockServer, signing_secret: &str) -> Box<dyn Notifier> {
        let url = format!("{}/open-apis/bot/v2/hook/hunter2", server.uri());
        let settings = Settings::from([
            ("url".into(), Secret::from(url)),
            ("signing_secret".into(), Secret::from(signing_secret)),
        ]);
        open("lark", settings).unwrap()
    }

    fn accepted() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({ "code": 0, "msg": "success", "data": {} }))
    }

    #[tokio::test]
    async fn lark_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/open-apis/bot/v2/hook/hunter2"))
            .and(body_json(json!({
                "msg_type": "interactive",
                "card": {
                    "config": { "wide_screen_mode": true },
                    "header": {
                        "template": "red",
                        "title": { "tag": "plain_text", "content": "my-shop did not deploy" },
                    },
                    "elements": [
                        { "tag": "div", "text": {
                            "tag": "plain_text",
                            "content": "Fix <cart> & \"checkout\"\nThe app never opened its port.",
                        }},
                        { "tag": "div", "fields": [{
                            "is_short": true,
                            "text": { "tag": "plain_text", "content": "Branch\nmain" },
                        }]},
                        { "tag": "action", "actions": [{
                            "tag": "button",
                            "text": { "tag": "plain_text", "content": "Open in Podnest" },
                            "type": "primary",
                            "url": "https://deploy.example.com/deploys/dpl_1",
                        }]},
                    ],
                },
            })))
            .respond_with(accepted())
            .expect(1)
            .mount(&server)
            .await;
        lark(&server, "").send(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn lark_signs_when_there_is_a_secret() {
        // Worked out with Python's hmac module from the steps in Lark's guide.
        assert_eq!(
            sign(&Secret::from("demo"), 1_599_360_473),
            "l1N0gAcBjdwBvGm1xMjOF0XSyaLRpR7tuO5dHfhAYc8="
        );
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(accepted()).mount(&server).await;
        lark(&server, "s3cret").send(&sample()).await.unwrap();

        let body: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
        let timestamp = body["timestamp"].as_str().unwrap().parse().unwrap();
        assert_eq!(body["sign"], sign(&Secret::from("s3cret"), timestamp));
    }

    #[tokio::test]
    async fn lark_explains_a_refusal() {
        for (status, code, expected) in [
            (200, 19021, "signing secret"),
            (200, 19024, "keyword"),
            (200, 9499, "9499"),
            (404, 0, "address"),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status)
                .set_body_json(json!({ "code": code, "msg": "no hunter2" }));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = lark(&server, "s3cret").send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Lark"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[test]
    fn a_long_message_stays_below_what_lark_takes() {
        let mut notice = sample();
        notice.title = "\"".repeat(100_000);
        notice.text = "\"".repeat(100_000);
        notice.facts = vec![notice.facts[0].clone(); 100];
        for fact in &mut notice.facts {
            fact.name = "\"".repeat(1_000);
            fact.value = "\"".repeat(1_000);
        }
        assert!(message(&notice).to_string().len() < 20_000);
    }
}
