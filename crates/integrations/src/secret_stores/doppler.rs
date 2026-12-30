//! Doppler: <https://docs.doppler.com/reference/secrets-get>
//!
//! A path is the name of one secret, such as `DATABASE_URL`. A service token already belongs to
//! one project and config. With another kind of token, both are settings.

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
        id: "doppler",
        name: "Doppler",
        label: Label::Experimental,
        fields: &[
            Field::secret(
                "token",
                "Token",
                "A service token that may only read, made under a config's Access tab. Paths are \
                 the names of secrets, such as DATABASE_URL.",
            ),
            Field::text(
                "project",
                "Project",
                "Leave empty for a service token. Otherwise the project's name.",
            )
            .optional(),
            Field::text(
                "config",
                "Config",
                "Leave empty for a service token. Otherwise the config's name, such as prd.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Doppler::new(settings, "https://api.doppler.com")?)),
    }
}

struct Doppler {
    http: Http,
    api: Url,
    token: Secret,
    /// Empty for a service token, which already belongs to one config.
    place: Vec<(&'static str, Secret)>,
}

#[derive(Deserialize)]
struct Answer {
    value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Value {
    /// With references to other secrets filled in.
    computed: Option<Secret>,
    computed_visibility: Option<String>,
}

impl Doppler {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        let place = match (settings.optional("project"), settings.optional("config")) {
            (Some(project), Some(config)) => vec![("project", project), ("config", config)],
            (None, None) => Vec::new(),
            (project, _) => {
                let missing = if project.is_none() { "project" } else { "config" };
                let message = "Fill in both the project and the config, or neither.";
                return Err(Error::invalid(missing, message));
            }
        };
        Ok(Self {
            http: Http::new("Doppler", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("token")?,
            place,
        })
    }
}

#[async_trait]
impl SecretStore for Doppler {
    async fn read(&self, path: &str) -> Result<Secret> {
        // Doppler's names never have these, so this is a path meant for another store.
        if path.is_empty() || path.contains(['/', '#']) {
            let message = "A path is only the name of a secret, such as DATABASE_URL.";
            return Err(Error::invalid("path", message));
        }
        let url = join(&self.api, ["v3", "configs", "config", "secret"])?;
        let mut request =
            self.http.get(url).bearer_auth(self.token.expose()).query(&[("name", path)]);
        for (name, value) in &self.place {
            request = request.query(&[(name, value.expose())]);
        }
        let missing = || Error::not_found("secret in Doppler");
        let value = match self.http.json::<Answer>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?.value,
        };
        if value.computed_visibility.as_deref() == Some("restricted") && value.computed.is_none() {
            let text = "keeps this value hidden from this token. Use a service token.";
            return Err(self.http.error(text));
        }
        value.computed.filter(|value| !value.expose().is_empty()).ok_or_else(missing)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn settings(more: &[(&str, &str)]) -> Settings {
        [("token", "hunter2")]
            .iter()
            .chain(more)
            .map(|(id, value)| ((*id).to_owned(), Secret::from(*value)))
            .collect()
    }

    fn doppler(server: &MockServer) -> Box<dyn SecretStore> {
        Box::new(Doppler::new(settings(&[]), &server.uri()).unwrap())
    }

    async fn answering(status: u16, body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v3/configs/config/secret"))
            .and(header("authorization", "Bearer hunter2"))
            .and(query_param("name", "URL"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn doppler_works_against_a_stand_in() {
        let body = json!({ "name": "URL", "value": { "raw": "${HOST}/db", "computed": "a/db" } });
        let server = answering(200, body).await;
        assert_eq!(doppler(&server).read("URL").await.unwrap().expose(), "a/db");
        let sent = &server.received_requests().await.unwrap()[0];
        assert_eq!(sent.url.query(), Some("name=URL"));
    }

    #[tokio::test]
    async fn a_project_and_config_are_sent_if_filled_in() {
        let body = json!({ "name": "URL", "value": { "computed": "a" } });
        let server = answering(200, body).await;
        let more = [("project", "shop"), ("config", "prd")];
        let store = Doppler::new(settings(&more), &server.uri()).unwrap();
        store.read("URL").await.unwrap();
        let sent = &server.received_requests().await.unwrap()[0];
        assert_eq!(sent.url.query(), Some("name=URL&project=shop&config=prd"));
    }

    #[test]
    fn a_project_without_a_config_is_explained() {
        for (filled, missing) in [("project", "config"), ("config", "project")] {
            let settings = settings(&[(filled, "x")]);
            let error = open::<dyn SecretStore>("doppler", settings).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == missing), "{error}");
        }
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let empty = json!({ "name": "URL", "value": { "raw": null, "computed": null } });
        for (status, body) in [(200, empty), (404, json!({ "success": false }))] {
            let server = answering(status, body).await;
            let error = doppler(&server).read("URL").await.unwrap_err();
            assert_eq!(error.code(), "not_found", "{status}");
            assert!(error.public_message().contains("secret in Doppler"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_restricted_secret_is_explained() {
        let value = json!({ "computed": null, "computedVisibility": "restricted" });
        let server = answering(200, json!({ "name": "URL", "value": value })).await;
        let error = doppler(&server).read("URL").await.unwrap_err();
        assert!(error.public_message().contains("service token"), "{error}");
    }

    #[tokio::test]
    async fn a_path_with_parts_is_explained_and_not_sent() {
        let server = MockServer::start().await;
        for path in ["", "shop/URL", "shop#URL"] {
            let error = doppler(&server).read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn doppler_explains_a_refusal_without_secrets() {
        let server = answering(401, json!({ "messages": ["bad hunter2"] })).await;
        let error = doppler(&server).read("URL").await.unwrap_err();
        assert!(error.public_message().contains("Doppler refused"), "{error}");
        assert!(!format!("{error} {error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn nothing_secret_is_logged() {
        let (log, _guard) = crate::secret_stores::infisical::caught_log::Log::start();
        let server = answering(200, json!({ "value": { "computed": "VALUE-SECRET" } })).await;
        doppler(&server).read("URL").await.unwrap();
        log.assert_without(&["hunter2", "VALUE-SECRET"]);
    }
}
