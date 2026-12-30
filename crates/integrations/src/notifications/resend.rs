//! Sends the message as an email through Resend.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use url::Url;

use super::{
    Notice, Notifier,
    email::{body, recipients, subject},
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "resend",
        name: "Resend",
        label: Label::Experimental,
        fields: &[
            Field::secret("api_key", "API key", "Create one in Resend under API Keys."),
            Field::text(
                "from",
                "From",
                "Such as Podnest <podnest@example.com>. Resend must have verified its domain.",
            ),
            Field::text("to", "To", "Up to 50 addresses, with commas between them."),
        ],
        open: |settings| Ok(Box::new(Resend::new(settings)?)),
    }
}

struct Resend {
    http: Http,
    api: Url,
    api_key: Secret,
    from: Secret,
    to: Vec<String>,
}

impl Resend {
    fn new(settings: Settings) -> Result<Self> {
        let to: Vec<_> = recipients(&settings)?.iter().map(ToString::to_string).collect();
        if to.len() > 50 {
            return Err(Error::invalid("to", "Resend takes at most 50 addresses."));
        }
        Ok(Self {
            http: Http::new("Resend", &settings)?,
            api: Url::parse("https://api.resend.com").internal()?,
            api_key: settings.need("api_key")?,
            from: settings.need("from")?,
            to,
        })
    }
}

#[async_trait]
impl Notifier for Resend {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let message = serde_json::json!({
            "from": self.from.expose().trim(),
            "to": self.to,
            "subject": subject(notice),
            "text": body(notice),
        });
        let request = self
            .http
            .post(join(&self.api, ["emails"])?)
            .bearer_auth(self.api_key.expose().trim())
            .json(&message);
        self.http.send(request).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::{Error, Secret};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::super::{Notifier, sample};
    use super::*;
    use crate::{Settings, open};

    fn settings(to: &str) -> Settings {
        [("api_key", "re_hunter2"), ("from", "Podnest <podnest@example.com>"), ("to", to)]
            .into_iter()
            .map(|(id, value)| (id.to_owned(), Secret::from(value)))
            .collect()
    }

    fn resend(server: &MockServer) -> Resend {
        let mut resend = Resend::new(settings("ops@example.com, dev@example.com")).unwrap();
        resend.api = server.uri().parse().unwrap();
        resend
    }

    #[tokio::test]
    async fn resend_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/emails"))
            .and(header("authorization", "Bearer re_hunter2"))
            .and(header_exists("user-agent"))
            .and(body_json(serde_json::json!({
                "from": "Podnest <podnest@example.com>",
                "to": ["ops@example.com", "dev@example.com"],
                "subject": "my-shop did not deploy",
                "text": "Fix <cart> & \"checkout\"\nThe app never opened its port.\n\n\
                         Branch: main\n\nhttps://deploy.example.com/deploys/dpl_1",
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "id": "1" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        resend(&server).send(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn resend_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
                "name": "validation_error",
                "message": "The example.com domain is not verified, re_hunter2.",
            })))
            .mount(&server)
            .await;
        let error = resend(&server).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("Resend answered: The example.com"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[test]
    fn resend_takes_at_most_50_addresses() {
        let many = vec!["a@example.com"; 51].join(",");
        for to in [many.as_str(), "nobody"] {
            let error = open::<dyn Notifier>("resend", settings(to)).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "to"), "{error}");
        }
    }
}
