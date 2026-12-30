//! Infisical, signing in with Universal Auth and reading with version 4 of the secrets API:
//! <https://infisical.com/docs/api-reference/endpoints/secrets/read>
//!
//! A path is the folder and the name of one secret, as Infisical shows them:
//! `DATABASE_URL`, or `backend/DATABASE_URL` for a secret in the folder `backend`. The project and
//! the environment are settings.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "infisical",
        name: "Infisical",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "If empty, it is https://us.infisical.com. For the EU it is \
                 https://eu.infisical.com. If you run it yourself, enter your own address.",
            )
            .optional(),
            Field::text(
                "client_id",
                "Client ID",
                "Of a machine identity with Universal Auth, under Access Control.",
            ),
            Field::secret(
                "client_secret",
                "Client secret",
                "Made for the same machine identity. It must be allowed to read the project.",
            ),
            Field::text("project_id", "Project ID", "Under the project's settings."),
            Field::text(
                "environment",
                "Environment",
                "The environment's short name, such as prod. Paths then look like \
                 DATABASE_URL or backend/DATABASE_URL.",
            ),
        ],
        open: |settings| Ok(Box::new(Infisical::new(settings)?)),
    }
}

struct Infisical {
    settings: Settings,
    url: Url,
    client_id: Secret,
    client_secret: Secret,
    project_id: Secret,
    environment: Secret,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    access_token: Secret,
}

#[derive(Deserialize)]
struct Answer {
    secret: Found,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    secret_value: Secret,
    #[serde(default)]
    secret_value_hidden: bool,
}

impl Infisical {
    fn new(mut settings: Settings) -> Result<Self> {
        settings.entry("url".into()).or_insert_with(|| "https://us.infisical.com".into());
        Ok(Self {
            url: settings.url("url")?,
            client_id: settings.need("client_id")?,
            client_secret: settings.need("client_secret")?,
            project_id: settings.need("project_id")?,
            environment: settings.need("environment")?,
            settings,
        })
    }

    /// Signs in. The session that comes back is also hidden from errors, like the settings.
    async fn sign_in(&self) -> Result<(Http, Secret)> {
        let http = Http::new("Infisical", &self.settings)?;
        let url = join(&self.url, ["api", "v1", "auth", "universal-auth", "login"])?;
        let request = http.post(url).json(&json!({
            "clientId": self.client_id.expose(),
            "clientSecret": self.client_secret.expose(),
        }));
        let token = match http.json::<Login>(request).await {
            // Not a missing secret: there is no Infisical at this address.
            Err(Error::NotFound { .. }) => {
                let message = "Infisical was not found at this address. Check it.";
                return Err(Error::invalid("url", message));
            }
            answer => answer?.access_token,
        };
        let mut hidden = self.settings.clone();
        hidden.insert("session".into(), token.clone());
        Ok((Http::new("Infisical", &hidden)?, token))
    }
}

/// Splits `backend/DATABASE_URL` into the folder `/backend` and the name.
fn split(path: &str) -> Result<(String, &str)> {
    let mut parts: Vec<_> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
    if parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err(Error::invalid("path", "A path looks like DATABASE_URL or folder/NAME."));
    }
    let name = parts.pop().unwrap_or_default();
    Ok((format!("/{}", parts.join("/")), name))
}

#[async_trait]
impl SecretStore for Infisical {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (folder, name) = split(path)?;
        let url = join(&self.url, ["api", "v4", "secrets", name])?;
        let (http, token) = self.sign_in().await?;
        let request = http.get(url).bearer_auth(token.expose()).query(&[
            ("projectId", self.project_id.expose()),
            ("environment", self.environment.expose()),
            ("secretPath", &folder),
        ]);
        let missing = || Error::not_found("secret in Infisical");
        let found = match http.json::<Answer>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?.secret,
        };
        // Infisical then answers with a stand-in text instead of the value.
        if found.secret_value_hidden {
            return Err(http.error("says this identity is not allowed to see the value."));
        }
        if found.secret_value.expose().is_empty() {
            return Err(missing());
        }
        Ok(found.secret_value)
    }
}

/// Catches every log line of one test, for this file and the other two of its kind.
#[cfg(test)]
pub(super) mod caught_log {
    use std::{
        io::Write,
        sync::{Arc, Mutex},
    };

    use tracing_subscriber::{filter::LevelFilter, util::SubscriberInitExt};

    #[derive(Clone, Default)]
    pub(crate) struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Log {
        /// Catches until the guard is dropped.
        pub(crate) fn start() -> (Self, tracing::subscriber::DefaultGuard) {
            let log = Self::default();
            let writer = log.clone();
            let guard = tracing_subscriber::fmt()
                .with_max_level(LevelFilter::TRACE)
                .with_writer(move || writer.clone())
                .finish()
                .set_default();
            (log, guard)
        }

        /// Fails if a line holds one of these, or if nothing was caught at all.
        pub(crate) fn assert_without(&self, secrets: &[&str]) {
            let log = String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned();
            assert!(log.contains("127.0.0.1"), "nothing was caught: {log}");
            for secret in secrets {
                let line = log.lines().find(|line| line.contains(secret));
                assert!(line.is_none(), "{secret} was logged: {line:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn infisical(server: &MockServer) -> Box<dyn SecretStore> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("client_id".into(), Secret::from("machine-1")),
            ("client_secret".into(), Secret::from("hunter2")),
            ("project_id".into(), Secret::from("shop-7")),
            ("environment".into(), Secret::from("prod")),
        ]);
        open("infisical", settings).unwrap()
    }

    async fn signing_in() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/auth/universal-auth/login"))
            .and(body_json(json!({ "clientId": "machine-1", "clientSecret": "hunter2" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "accessToken": "session-9" })),
            )
            .mount(&server)
            .await;
        server
    }

    async fn holding(name: &str, folder: &str, secret: serde_json::Value) -> MockServer {
        let server = signing_in().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v4/secrets/{name}")))
            .and(header("authorization", "Bearer session-9"))
            .and(query_param("projectId", "shop-7"))
            .and(query_param("environment", "prod"))
            .and(query_param("secretPath", folder))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "secret": secret })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn infisical_works_against_a_stand_in() {
        let secret = json!({ "secretValue": "postgres://db", "secretValueHidden": false });
        for (path, folder) in [("URL", "/"), ("/shop/api/URL", "/shop/api")] {
            let server = holding("URL", folder, secret.clone()).await;
            let value = infisical(&server).read(path).await.unwrap();
            assert_eq!(value.expose(), "postgres://db", "{path}");
        }
    }

    #[tokio::test]
    async fn a_hidden_or_empty_value_is_never_handed_out() {
        let hidden = json!({ "secretValue": "<hidden-by-infisical>", "secretValueHidden": true });
        let server = holding("URL", "/", hidden).await;
        let error = infisical(&server).read("URL").await.unwrap_err();
        assert!(error.public_message().contains("not allowed"), "{error}");

        let server = holding("URL", "/", json!({ "secretValue": "" })).await;
        assert_eq!(infisical(&server).read("URL").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let server = signing_in().await;
        let error = infisical(&server).read("URL").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert!(error.public_message().contains("secret in Infisical"), "{error}");
    }

    #[tokio::test]
    async fn a_wrong_address_is_not_taken_for_a_missing_secret() {
        let server = MockServer::start().await;
        let error = infisical(&server).read("URL").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.public_message().contains("address"), "{error}");
    }

    #[tokio::test]
    async fn a_bad_path_sends_nothing() {
        let server = MockServer::start().await;
        let store = infisical(&server);
        for path in ["", "/", "a//B", "a/../B", "a/"] {
            assert_eq!(store.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn infisical_explains_a_refusal_without_secrets() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = infisical(&server).read("URL").await.unwrap_err();
        assert!(error.public_message().contains("Infisical refused"), "{error}");
        assert!(!format!("{error} {error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn an_echoed_session_token_is_hidden() {
        let server = signing_in().await;
        let echo = json!({ "message": "bad request from session-9 with hunter2" });
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(400).set_body_json(echo))
            .mount(&server)
            .await;
        let error = infisical(&server).read("URL").await.unwrap_err();
        assert!(error.public_message().contains("from *** with ***"), "{error}");
        assert!(!format!("{error:?}").contains("session-9"));
    }

    #[tokio::test]
    async fn nothing_secret_is_logged() {
        let (log, _guard) = super::caught_log::Log::start();
        let secret = json!({ "secretValue": "VALUE-SECRET" });
        let server = holding("URL", "/", secret).await;
        infisical(&server).read("URL").await.unwrap();
        log.assert_without(&["hunter2", "session-9", "VALUE-SECRET"]);
    }
}
