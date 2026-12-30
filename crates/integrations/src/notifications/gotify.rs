//! Gotify: <https://gotify.net/docs/pushmsg> and <https://gotify.net/docs/msgextras>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::json;
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "gotify",
        name: "Gotify",
        label: Label::Experimental,
        fields: &[
            Field::text("url", "Server address", "The address of your Gotify server."),
            Field::secret(
                "token",
                "Application token",
                "In Gotify, open Apps, create an application and copy its token.",
            ),
        ],
        open: |settings| Ok(Box::new(Gotify::new(settings)?)),
    }
}

struct Gotify {
    http: Http,
    url: Url,
    token: Secret,
}

impl Gotify {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Gotify", &settings)?,
            url: join(&settings.url("url")?, ["message"])?,
            token: settings.need("token")?,
        })
    }
}

#[async_trait]
impl Notifier for Gotify {
    async fn send(&self, notice: &Notice) -> Result<()> {
        // The Android app plays a sound from 4 on, and shows 8 and more over other apps.
        let priority = match notice.level {
            Level::Info | Level::Success => 5,
            Level::Warning => 6,
            Level::Error => 8,
        };
        let mut body = json!({
            "title": notice.title,
            "message": message(notice),
            "priority": priority,
            // As Markdown, a commit message could make the app load a picture from anywhere.
            "extras": { "client::display": { "contentType": "text/plain" } },
        });
        if let Some(url) = &notice.url {
            body["extras"]["client::notification"] = json!({ "click": { "url": url } });
        }
        let request = self.http.post(self.url.clone()).header("x-gotify-key", self.token.expose());
        match self.http.send(request.json(&body)).await {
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

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn gotify(server: &MockServer) -> Box<dyn Notifier> {
        let settings = Settings::from([
            ("url".into(), Secret::from(format!("{}/gotify/", server.uri()))),
            ("token".into(), Secret::from("hunter2")),
        ]);
        open("gotify", settings).unwrap()
    }

    #[tokio::test]
    async fn gotify_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/gotify/message"))
            .and(header("x-gotify-key", "hunter2"))
            .and(body_json(json!({
                "title": "my-shop did not deploy",
                "message": "Branch: main\n\nFix <cart> & \"checkout\"\nThe app never opened its port.",
                "priority": 8,
                "extras": {
                    "client::display": { "contentType": "text/plain" },
                    "client::notification": {
                        "click": { "url": "https://deploy.example.com/deploys/dpl_1" },
                    },
                },
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        gotify(&server).send(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn a_notice_with_only_a_title_is_sent() {
        let server = MockServer::start().await;
        Mock::given(body_json(json!({
            "title": "my-shop did not deploy",
            "message": "my-shop did not deploy",
            "priority": 5,
            "extras": { "client::display": { "contentType": "text/plain" } },
        })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
        let mut notice = sample();
        notice.level = Level::Success;
        notice.text.clear();
        notice.facts.clear();
        notice.url = None;
        gotify(&server).send(&notice).await.unwrap();
    }

    #[tokio::test]
    async fn gotify_explains_a_refusal() {
        for status in [401, 404] {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(&server).await;
            let error = gotify(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Gotify"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
