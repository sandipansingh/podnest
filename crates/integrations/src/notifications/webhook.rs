//! Sends the message as JSON to an address of the person's choice.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use url::Url;

use super::{Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read, signature};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "webhook",
        name: "Webhook",
        label: Label::Experimental,
        fields: &[
            // Secret, because many programs put a token in the address.
            Field::secret("url", "Address", "Podnest sends each message there as JSON with POST."),
            Field::secret(
                "signing_secret",
                "Signing secret",
                "If set, the header X-Podnest-Signature holds sha256= and the HMAC-SHA256 of the \
                 body, so that the receiver can check who sent it.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Webhook::new(settings)?)),
    }
}

struct Webhook {
    http: Http,
    url: Url,
    signing_secret: Option<Secret>,
}

impl Webhook {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Webhook", &settings)?,
            url: settings.url("url")?,
            signing_secret: settings.optional("signing_secret"),
        })
    }
}

#[async_trait]
impl Notifier for Webhook {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let body = serde_json::to_vec(notice).internal()?;
        let mut request =
            self.http.post(self.url.clone()).header("content-type", "application/json");
        if let Some(secret) = &self.signing_secret {
            request = request.header("x-podnest-signature", signature::sign(secret, &body));
        }
        match self.http.send(request.body(body)).await {
            Err(Error::NotFound { .. }) => Err(self.http.error("found nothing at this address.")),
            result => result.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn webhook(server: &MockServer) -> Box<dyn Notifier> {
        let settings = Settings::from([
            ("url".into(), Secret::from(format!("{}/hook/hunter2", server.uri()))),
            ("signing_secret".into(), Secret::from("s3cret")),
        ]);
        open("webhook", settings).unwrap()
    }

    #[tokio::test]
    async fn webhook_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/hook/hunter2"))
            .and(header("content-type", "application/json"))
            .and(body_json(serde_json::json!({
                "event": "deploy.failed",
                "level": "error",
                "title": "my-shop did not deploy",
                "text": "Fix <cart> & \"checkout\"\nThe app never opened its port.",
                "facts": [{ "name": "Branch", "value": "main" }],
                "url": "https://deploy.example.com/deploys/dpl_1",
                "at_ms": 1_798_675_200_000_i64,
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        webhook(&server).send(&sample()).await.unwrap();

        let request = &server.received_requests().await.unwrap()[0];
        let signature = request.headers["x-podnest-signature"].to_str().unwrap();
        assert!(signature::is_signed(&Secret::from("s3cret"), &request.body, signature));
    }

    #[tokio::test]
    async fn webhook_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = webhook(&server).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("Webhook"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }
}
