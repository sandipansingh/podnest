//! Scaleway Secret Manager: <https://www.scaleway.com/en/developers/api/secret-manager>
//!
//! A path is a secret's folder and name: `shop/database-url`, or only the name if it is in no
//! folder. If the secret holds JSON, as a key and value secret does, `#` picks one value of it:
//! `shop/env#DATABASE_URL`. The newest enabled version is read.

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "scaleway",
        name: "Scaleway Secret Manager",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "secret_key",
                "Secret key",
                "The secret key of an API key that may read secrets and their values.",
            ),
            Field::text(
                "project_id",
                "Project ID",
                "From the project's settings. A path is a secret's folder and name, such as \
                 shop/database-url. For a key and value secret, shop/env#DATABASE_URL picks one.",
            ),
            Field::text("region", "Region", "fr-par, nl-ams or pl-waw. If empty, fr-par.")
                .optional(),
        ],
        open: |settings| Ok(Box::new(Scaleway::new(settings)?)),
    }
}

struct Scaleway {
    http: Http,
    url: Url,
    key: Secret,
    project: Secret,
    region: Secret,
}

#[derive(Deserialize)]
struct Answer {
    data: Secret,
}

impl Scaleway {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Scaleway", &settings)?,
            url: Url::parse("https://api.scaleway.com").expect("a valid address"),
            key: settings.need("secret_key")?,
            project: settings.need("project_id")?,
            region: settings.optional("region").unwrap_or_else(|| "fr-par".into()),
        })
    }
}

#[async_trait]
impl SecretStore for Scaleway {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (path, key) = match path.split_once('#') {
            Some((path, key)) => (path, Some(key)),
            None => (path, None),
        };
        let path = path.strip_prefix('/').unwrap_or(path);
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            let message = "A path is a secret's folder and name, such as shop/database-url.";
            return Err(Error::invalid("path", message));
        }
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let region = self.region.expose().trim();
        let url = join(
            &self.url,
            ["secret-manager", "v1beta1", "regions", region, "secrets-by-path", "versions"]
                .into_iter()
                .chain(["latest_enabled", "access"]),
        )?;
        let folder = format!("/{folder}");
        let request = self.http.get(url).header("x-auth-token", self.key.expose()).query(&[
            ("secret_path", folder.as_str()),
            ("secret_name", name),
            ("project_id", self.project.expose().trim()),
        ]);
        let missing = || Error::not_found("secret in Scaleway");
        let answer = match self.http.json::<Answer>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?,
        };
        // The errors of both decoders can quote the value, so they are left out.
        let value = STANDARD
            .decode(answer.data.expose())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| Error::invalid("path", "This secret is not text."))?;
        let value = match key {
            Some(key) => {
                let Ok(mut values) = serde_json::from_str::<BTreeMap<String, Value>>(&value) else {
                    let message = "This secret is not JSON with names, so leave out the # part.";
                    return Err(Error::invalid("path", message));
                };
                match values.remove(key).ok_or_else(missing)? {
                    Value::String(text) => text,
                    other => other.to_string(),
                }
            }
            None => value,
        };
        if value.is_empty() {
            return Err(missing());
        }
        Ok(Secret::from(value))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const KEY: &str = "key-hunter2";

    fn settings() -> Settings {
        Settings::from([
            ("secret_key".into(), Secret::from(KEY)),
            ("project_id".into(), Secret::from("my-project")),
        ])
    }

    fn scaleway(server: &MockServer) -> Scaleway {
        let mut scaleway = Scaleway::new(settings()).unwrap();
        scaleway.url = Url::parse(&server.uri()).unwrap();
        scaleway
    }

    async fn holding(folder: &str, name: &str, data: &[u8]) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/secret-manager/v1beta1/regions/fr-par/secrets-by-path/versions/latest_enabled/access",
            ))
            .and(query_param("secret_path", folder))
            .and(query_param("secret_name", name))
            .and(query_param("project_id", "my-project"))
            .and(header("x-auth-token", KEY))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "secret_id": "1", "revision": 2, "data": STANDARD.encode(data), "type": "opaque",
            })))
            .mount(&server)
            .await;
        server
    }

    fn assert_no_secret(error: &Error) {
        let shown = format!("{error} {error:?} {}", error.public_message());
        for secret in [KEY, "stored-value"] {
            assert!(!shown.contains(secret), "{error:?}");
        }
    }

    #[tokio::test]
    async fn scaleway_works_against_a_stand_in() {
        let server = holding("/shop/production", "database-url", b"postgres://db").await;
        let scaleway = scaleway(&server);
        for path in ["shop/production/database-url", "/shop/production/database-url"] {
            assert_eq!(scaleway.read(path).await.unwrap().expose(), "postgres://db");
        }
    }

    #[tokio::test]
    async fn a_secret_outside_any_folder() {
        let server = holding("/", "database-url", b"postgres://db").await;
        let value = scaleway(&server).read("database-url").await.unwrap();
        assert_eq!(value.expose(), "postgres://db");
    }

    #[tokio::test]
    async fn a_name_picks_one_value() {
        let server = holding("/", "env", br#"{"URL":"postgres://db","PORT":5432}"#).await;
        let scaleway = scaleway(&server);
        assert_eq!(scaleway.read("env#URL").await.unwrap().expose(), "postgres://db");
        assert_eq!(scaleway.read("env#PORT").await.unwrap().expose(), "5432");
        assert_eq!(scaleway.read("env#NOPE").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn a_name_for_plain_text_is_explained_without_the_value() {
        let server = holding("/", "env", b"stored-value").await;
        let error = scaleway(&server).read("env#URL").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert_no_secret(&error);
    }

    #[tokio::test]
    async fn a_file_that_is_not_text_is_refused() {
        let server = holding("/", "env", &[0xff, 0xfe]).await;
        let error = scaleway(&server).read("env").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
    }

    #[tokio::test]
    async fn a_missing_or_empty_secret_is_not_found() {
        let server = holding("/", "env", b"").await;
        let scaleway = scaleway(&server);
        for path in ["env", "other"] {
            assert_eq!(scaleway.read(path).await.unwrap_err().code(), "not_found", "{path}");
        }
    }

    #[tokio::test]
    async fn a_path_without_a_name_is_not_sent() {
        let server = MockServer::start().await;
        let scaleway = scaleway(&server);
        for path in ["", "/", "shop/", "shop//env", "../env", "#URL"] {
            assert_eq!(scaleway.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn scaleway_explains_a_refusal() {
        for status in [400, 401, 403] {
            let server = MockServer::start().await;
            let body = json!({ "message": format!("denied for {KEY}") });
            Mock::given(any())
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let error = scaleway(&server).read("env").await.unwrap_err();
            assert!(error.public_message().contains("Scaleway"), "{error}");
            assert_no_secret(&error);
        }
    }

    #[test]
    fn scaleway_opens_from_its_settings() {
        crate::open::<dyn SecretStore>("scaleway", settings()).unwrap();
    }
}
