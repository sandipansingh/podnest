//! Phase, through its public REST API: <https://docs.phase.dev/public-api/secrets>
//! The app needs server-side encryption switched on.
//!
//! A path is the folder and the key of one secret: `DATABASE_URL`, or `backend/DATABASE_URL` for a
//! secret in the folder `backend`. The app and the environment are settings.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use url::Url;

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "phase",
        name: "Phase",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "If empty, it is Phase Cloud. If you run it yourself, enter your address with \
                 /service/public at the end.",
            )
            .optional(),
            Field::secret(
                "token",
                "API token",
                "The REST API token of a service account. It begins with ServiceAccount. Copy all \
                 of it.",
            ),
            Field::text(
                "app_id",
                "App ID",
                "Under the app's settings. The app needs server-side encryption switched on.",
            ),
            Field::text(
                "environment",
                "Environment",
                "The environment's name, such as Production. Paths then look like DATABASE_URL \
                 or backend/DATABASE_URL.",
            ),
        ],
        open: |settings| Ok(Box::new(Phase::new(settings)?)),
    }
}

struct Phase {
    http: Http,
    url: Url,
    token: Secret,
    app_id: Secret,
    environment: Secret,
}

#[derive(Deserialize)]
struct Found {
    key: String,
    value: Secret,
    path: String,
}

impl Phase {
    fn new(mut settings: Settings) -> Result<Self> {
        settings.entry("url".into()).or_insert_with(|| "https://api.phase.dev".into());
        let token = Secret::from(settings.need("token")?.expose().trim());
        // The kind of the token is part of what Phase wants to get.
        let bare = match token.expose().split_once(' ') {
            Some(("ServiceAccount" | "User", bare)) => Secret::from(bare),
            _ => {
                let message = "Copy the REST API token. It begins with ServiceAccount or User.";
                return Err(Error::invalid("token", message));
            }
        };
        let mut hidden = settings.clone();
        hidden.insert("bare_token".into(), bare);
        Ok(Self {
            http: Http::new("Phase", &hidden)?,
            url: settings.url("url")?,
            token,
            app_id: settings.need("app_id")?,
            environment: settings.need("environment")?,
        })
    }
}

/// Splits `backend/DATABASE_URL` into the folder `/backend` and the key.
fn split(path: &str) -> Result<(String, &str)> {
    let mut parts: Vec<_> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
    if parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err(Error::invalid("path", "A path looks like DATABASE_URL or folder/NAME."));
    }
    let key = parts.pop().unwrap_or_default();
    Ok((format!("/{}", parts.join("/")), key))
}

#[async_trait]
impl SecretStore for Phase {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (folder, key) = split(path)?;
        // Django, which Phase is built with, redirects an address without the last slash.
        let mut url = join(&self.url, ["v1", "secrets"])?;
        url.set_path(&format!("{}/", url.path()));
        let request = self.http.get(url).bearer_auth(self.token.expose()).query(&[
            ("app_id", self.app_id.expose()),
            ("env", self.environment.expose()),
            ("key", key),
            ("path", &folder),
        ]);
        let missing = || Error::not_found("secret in Phase");
        let found = match self.http.json::<Vec<Found>>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?,
        };
        // Phase answers with a list. A server that ignored a filter must not decide the value.
        found
            .into_iter()
            .find(|secret| {
                secret.key == key
                    && secret.path.trim_end_matches('/') == folder.trim_end_matches('/')
            })
            .map(|secret| secret.value)
            .filter(|value| !value.expose().is_empty())
            .ok_or_else(missing)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn settings(url: String, token: &str) -> Settings {
        Settings::from([
            ("url".into(), Secret::from(url)),
            ("token".into(), Secret::from(token)),
            ("app_id".into(), Secret::from("app-7")),
            ("environment".into(), Secret::from("Production")),
        ])
    }

    fn phase(server: &MockServer) -> Box<dyn SecretStore> {
        open("phase", settings(server.uri(), "ServiceAccount hunter2")).unwrap()
    }

    async fn holding(folder: &str, secrets: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            // Without the last slash Phase redirects, and Podnest does not follow.
            .and(path("/v1/secrets/"))
            .and(header("authorization", "Bearer ServiceAccount hunter2"))
            .and(query_param("app_id", "app-7"))
            .and(query_param("env", "Production"))
            .and(query_param("key", "URL"))
            .and(query_param("path", folder))
            .respond_with(ResponseTemplate::new(200).set_body_json(secrets))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn phase_works_against_a_stand_in() {
        for (path, folder) in [("URL", "/"), ("/shop/api/URL", "/shop/api")] {
            let found = json!([{ "key": "URL", "value": "postgres://db", "path": folder }]);
            let server = holding(folder, found).await;
            let value = phase(&server).read(path).await.unwrap();
            assert_eq!(value.expose(), "postgres://db", "{path}");
        }
    }

    #[tokio::test]
    async fn another_secret_is_never_handed_out() {
        let others = json!([
            { "key": "OTHER", "value": "a", "path": "/" },
            { "key": "URL", "value": "b", "path": "/staging" },
            { "key": "URL", "value": "", "path": "/" },
        ]);
        let server = holding("/", others).await;
        let error = phase(&server).read("URL").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert!(error.public_message().contains("secret in Phase"), "{error}");
    }

    #[tokio::test]
    async fn a_token_of_the_wrong_kind_is_explained() {
        for token in ["pss_service:v2:hunter2", "hunter2"] {
            let settings = settings("https://api.phase.dev".into(), token);
            let error = open::<dyn SecretStore>("phase", settings).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "token"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn a_bad_path_sends_nothing() {
        let server = MockServer::start().await;
        let store = phase(&server);
        for path in ["", "/", "a//B", "a/../B", "a/"] {
            assert_eq!(store.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn phase_explains_a_refusal_without_secrets() {
        for (status, words) in [(403, "Phase refused"), (400, "SSE is off for ***")] {
            let server = MockServer::start().await;
            // Only the part after the kind of token, as a careless server might repeat it.
            let body = json!({ "error": "SSE is off for hunter2" });
            Mock::given(any())
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let error = phase(&server).read("URL").await.unwrap_err();
            assert!(error.public_message().contains(words), "{error}");
            assert!(!format!("{error} {error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn nothing_secret_is_logged() {
        let (log, _guard) = crate::secret_stores::infisical::caught_log::Log::start();
        let found = json!([{ "key": "URL", "value": "VALUE-SECRET", "path": "/" }]);
        let server = holding("/", found).await;
        phase(&server).read("URL").await.unwrap();
        log.assert_without(&["hunter2", "VALUE-SECRET"]);
    }
}
