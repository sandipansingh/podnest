//! HashiCorp Vault and OpenBao, version 2 of their key-value store:
//! <https://developer.hashicorp.com/vault/api-docs/secret/kv/kv-v2>
//!
//! A path is the secret's path inside the store, and the name of one value in it:
//! `shop/production#DATABASE_URL`. The name can be left out if there is only one value.

use std::collections::BTreeMap;

use async_trait::async_trait;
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
        id: "vault",
        name: "Vault or OpenBao",
        label: Label::Experimental,
        fields: &[
            Field::text("url", "Address", "Where it runs, such as https://vault.example.com:8200."),
            Field::secret("token", "Token", "A token that may read the secrets Podnest needs."),
            Field::text(
                "mount",
                "Store",
                "The name of the key-value store, version 2. If empty, it is \"secret\". Paths \
                 then look like shop/production#DATABASE_URL.",
            )
            .optional(),
            Field::text("namespace", "Namespace", "Only for Vault Enterprise and HCP Vault.")
                .optional(),
        ],
        open: |settings| Ok(Box::new(Vault::new(settings)?)),
    }
}

struct Vault {
    http: Http,
    url: Url,
    token: Secret,
    mount: String,
    namespace: Option<Secret>,
}

#[derive(Deserialize)]
struct Answer {
    data: Version,
}

#[derive(Deserialize)]
struct Version {
    data: Option<BTreeMap<String, Value>>,
}

impl Vault {
    fn new(settings: Settings) -> Result<Self> {
        let mount = settings.optional("mount").unwrap_or_else(|| "secret".into());
        Ok(Self {
            http: Http::new("Vault", &settings)?,
            url: settings.url("url")?,
            token: settings.need("token")?,
            mount: mount.expose().trim_matches('/').to_owned(),
            namespace: settings.optional("namespace"),
        })
    }
}

#[async_trait]
impl SecretStore for Vault {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (path, name) = match path.split_once('#') {
            Some((path, name)) => (path, Some(name)),
            None => (path, None),
        };
        let parts = ["v1"].into_iter().chain(self.mount.split('/')).chain(["data"]);
        let url = join(&self.url, parts.chain(path.split('/')))?;
        let mut request = self.http.get(url).header("x-vault-token", self.token.expose());
        if let Some(namespace) = &self.namespace {
            request = request.header("x-vault-namespace", namespace.expose());
        }
        let missing = || Error::not_found("secret in Vault");
        let answer = match self.http.json::<Answer>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?,
        };
        let mut values = answer.data.data.ok_or_else(missing)?;
        let value = match name {
            Some(name) => values.remove(name),
            None if values.len() > 1 => {
                let names: Vec<_> = values.keys().map(|name| format!("#{name}")).collect();
                let message =
                    format!("Add which value you want to the path: {}.", names.join(", "));
                return Err(Error::invalid("path", message));
            }
            None => values.into_values().next(),
        };
        Ok(match value.ok_or_else(missing)? {
            Value::String(text) => Secret::from(text),
            other => Secret::from(other.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    fn vault(server: &MockServer) -> Box<dyn SecretStore> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("token".into(), Secret::from("hunter2")),
            ("namespace".into(), Secret::from("admin")),
        ]);
        open("vault", settings).unwrap()
    }

    async fn holding(data: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/secret/data/shop/production"))
            .and(header("x-vault-token", "hunter2"))
            .and(header("x-vault-namespace", "admin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": { "data": data, "metadata": { "version": 2 } },
            })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn vault_works_against_a_stand_in() {
        let server = holding(json!({ "URL": "postgres://db", "PORT": 5432 })).await;
        let vault = vault(&server);
        assert_eq!(vault.read("shop/production#URL").await.unwrap().expose(), "postgres://db");
        assert_eq!(vault.read("shop/production#PORT").await.unwrap().expose(), "5432");
    }

    #[tokio::test]
    async fn a_single_value_needs_no_name() {
        let server = holding(json!({ "URL": "postgres://db" })).await;
        let value = vault(&server).read("shop/production").await.unwrap();
        assert_eq!(value.expose(), "postgres://db");
    }

    #[tokio::test]
    async fn an_unclear_path_is_explained_without_values() {
        let server = holding(json!({ "A": "one", "B": "two" })).await;
        let error = vault(&server).read("shop/production").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.public_message().contains("#A"), "{error}");
        assert!(!format!("{error:?}").contains("one"));
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let server = holding(json!({ "A": "one" })).await;
        let vault = vault(&server);
        for path in ["shop/production#B", "shop/staging"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "not_found", "{path}");
        }
        // How Vault answers for a deleted version.
        let deleted = holding(json!(null)).await;
        let error = self::vault(&deleted).read("shop/production").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn a_path_cannot_reach_other_parts_of_vault() {
        let server = MockServer::start().await;
        let vault = vault(&server);
        for path in ["", "../../sys/health", "a//b", "a/../b"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn vault_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = vault(&server).read("shop/production#A").await.unwrap_err();
        assert!(error.public_message().contains("Vault"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
