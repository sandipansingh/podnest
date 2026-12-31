//! Pushover's message API: <https://pushover.net/api>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::json;
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

/// Pushover refuses what is longer.
const MESSAGE_CHARS: usize = 1024;
const TITLE_CHARS: usize = 250;
const URL_CHARS: usize = 512;

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "pushover",
        name: "Pushover",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "token",
                "API token",
                "Create an application at pushover.net/apps/build and copy its API token.",
            ),
            Field::secret(
                "user_key",
                "User or group key",
                "Shown on your pushover.net dashboard. A group key sends to all its members.",
            ),
            Field::text(
                "device",
                "Device",
                "The name of one device, or several with commas. Leave empty to send to all.",
            )
            .optional(),
        ],
        open: |settings| {
            Ok(Box::new(Pushover::new(settings, "https://api.pushover.net/1/messages.json")?))
        },
    }
}

struct Pushover {
    http: Http,
    api: Url,
    token: Secret,
    user_key: Secret,
    device: Option<Secret>,
}

impl Pushover {
    fn new(mut settings: Settings, api: &str) -> Result<Self> {
        let token = settings.need("token")?;
        let user_key = settings.need("user_key")?;
        // Not a secret, so it is not hidden in Pushover's words.
        let device = settings.remove("device");
        Ok(Self {
            http: Http::new("Pushover", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token,
            user_key,
            device,
        })
    }
}

#[async_trait]
impl Notifier for Pushover {
    async fn send(&self, notice: &Notice) -> Result<()> {
        // 1 also arrives in a person's quiet hours.
        let priority = match notice.level {
            Level::Error => 1,
            Level::Info | Level::Success | Level::Warning => 0,
        };
        let mut body = json!({
            "token": self.token.expose(),
            "user": self.user_key.expose(),
            "title": cut(&notice.title, TITLE_CHARS),
            "message": cut(&message(notice), MESSAGE_CHARS),
            "priority": priority,
            "timestamp": notice.at_ms / 1000,
        });
        if let Some(device) = &self.device {
            body["device"] = json!(device.expose());
        }
        if let Some(url) = notice.url.as_ref().filter(|url| url.chars().count() <= URL_CHARS) {
            body["url"] = json!(url);
            body["url_title"] = json!("Open in Podnest");
        }
        self.http.send(self.http.post(self.api.clone()).json(&body)).await.map(drop)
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

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::notifications::sample;

    fn pushover(server: &MockServer, device: Option<&str>) -> Pushover {
        let mut settings = Settings::from([
            ("token".into(), Secret::from("hunter2")),
            ("user_key".into(), Secret::from("u5er")),
        ]);
        if let Some(device) = device {
            settings.insert("device".into(), device.into());
        }
        Pushover::new(settings, &format!("{}/1/messages.json", server.uri())).unwrap()
    }

    async fn accepting() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/1/messages.json"))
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
    async fn pushover_works_against_a_stand_in() {
        let server = accepting().await;
        pushover(&server, Some("phone")).send(&sample()).await.unwrap();
        assert_eq!(
            sent(&server).await,
            json!({
                "token": "hunter2",
                "user": "u5er",
                "device": "phone",
                "title": "my-shop did not deploy",
                "message": "Branch: main\n\nFix <cart> & \"checkout\"\nThe app never opened its port.",
                "priority": 1,
                "timestamp": 1_798_675_200,
                "url": "https://deploy.example.com/deploys/dpl_1",
                "url_title": "Open in Podnest",
            })
        );
    }

    #[tokio::test]
    async fn a_long_notice_is_cut_to_what_pushover_takes() {
        let server = accepting().await;
        let mut notice = sample();
        notice.level = Level::Info;
        notice.title = "ä".repeat(2_000);
        notice.text = "ä".repeat(5_000);
        notice.url = Some(format!("https://deploy.example.com/{}", "a".repeat(600)));
        pushover(&server, None).send(&notice).await.unwrap();
        let body = sent(&server).await;
        let message = body["message"].as_str().unwrap();
        assert!(message.ends_with('…'));
        assert_eq!(message.chars().count(), 1024);
        assert_eq!(body["title"].as_str().unwrap().chars().count(), 250);
        assert_eq!(body["priority"], 0);
        // Half an address would lead nowhere.
        assert_eq!(body.get("url"), None);
        assert_eq!(body.get("url_title"), None);
        assert_eq!(body.get("device"), None);
    }

    #[tokio::test]
    async fn pushover_explains_a_refusal() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(400).set_body_json(json!({
            "user": "invalid", "errors": ["user u5er is invalid"], "status": 0,
        }));
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = pushover(&server, None).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("Pushover"), "{error}");
        assert!(error.public_message().contains("is invalid"), "{error}");
        let all = format!("{error:?}");
        assert!(!all.contains("hunter2") && !all.contains("u5er"), "{all}");
    }
}
