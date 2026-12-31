//! Azure Key Vault: <https://learn.microsoft.com/en-us/rest/api/keyvault/secrets/get-secret>
//! It signs in as an app registration:
//! <https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-client-creds-grant-flow>
//!
//! A path is the name of a secret: `database-url`. If the secret holds JSON, `#` picks one value of
//! it: `shop#DATABASE_URL`. Only Azure's public cloud is supported, not the national ones.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use serde_json::Value;
use url::{Url, form_urlencoded};

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

const NAME: &str = "Azure Key Vault";

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "azure_key_vault",
        name: "Azure Key Vault",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Vault address",
                "The \"Vault URI\" on the overview page of the key vault. A path is the name of a \
                 secret, such as database-url. If the secret holds JSON, shop#DATABASE_URL picks \
                 one value.",
            ),
            Field::text("tenant_id", "Directory (tenant) ID", "From the app registration in Entra."),
            Field::text("client_id", "Application (client) ID", "From the same app registration."),
            Field::secret(
                "client_secret",
                "Client secret",
                "The value of a client secret of that app. The app needs the role \"Key Vault \
                 Secrets User\" on the vault.",
            ),
        ],
        open: |settings| Ok(Box::new(AzureKeyVault::new(settings)?)),
    }
}

struct AzureKeyVault {
    settings: Settings,
    url: Url,
    login: Url,
    tenant: Secret,
    client: Secret,
    client_secret: Secret,
}

#[derive(Deserialize)]
struct Token {
    access_token: Secret,
}

#[derive(Deserialize)]
struct Answer {
    value: Secret,
}

impl AzureKeyVault {
    fn new(settings: Settings) -> Result<Self> {
        let url = settings.url("url")?;
        // Over http, the token and the secret would travel where anyone on the way can read them.
        if url.scheme() != "https" {
            return Err(Error::invalid("url", "The vault address must start with https://."));
        }
        Ok(Self {
            url,
            login: Url::parse("https://login.microsoftonline.com").expect("a valid address"),
            tenant: settings.need("tenant_id")?,
            client: settings.need("client_id")?,
            client_secret: settings.need("client_secret")?,
            settings,
        })
    }

    async fn sign_in(&self) -> Result<Secret> {
        let http = Http::new(NAME, &self.settings)?;
        let url = join(&self.login, [self.tenant.expose().trim(), "oauth2", "v2.0", "token"])?;
        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "client_credentials")
            .append_pair("client_id", self.client.expose().trim())
            .append_pair("client_secret", self.client_secret.expose())
            .append_pair("scope", "https://vault.azure.net/.default")
            .finish();
        let request =
            http.post(url).header("content-type", "application/x-www-form-urlencoded").body(form);
        match http.json::<Token>(request).await {
            // Otherwise it would read as if the secret were missing.
            Err(Error::NotFound { .. }) => {
                Err(Error::invalid("tenant_id", "Azure does not know this directory (tenant) ID."))
            }
            token => Ok(token?.access_token),
        }
    }
}

#[async_trait]
impl SecretStore for AzureKeyVault {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (secret, key) = match path.split_once('#') {
            Some((secret, key)) => (secret, Some(key)),
            None => (path, None),
        };
        if secret.is_empty() || !secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            let message = "A path is the name of a secret: letters, digits and dashes.";
            return Err(Error::invalid("path", message));
        }
        let token = self.sign_in().await?;
        // Knows the token too, so that an error from the vault cannot repeat it.
        let mut hidden = self.settings.clone();
        hidden.insert("access_token".into(), token.clone());
        let http = Http::new(NAME, &hidden)?;
        let url = join(&self.url, ["secrets", secret])?;
        let request =
            http.get(url).query(&[("api-version", "2025-07-01")]).bearer_auth(token.expose());
        let missing = || Error::not_found("secret in Azure Key Vault");
        let value = match http.json::<Answer>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            answer => answer?.value,
        };
        let value = match key {
            Some(key) => {
                let Ok(mut values) =
                    serde_json::from_str::<BTreeMap<String, Value>>(value.expose())
                else {
                    let message = "This secret is not JSON with names, so leave out the # part.";
                    return Err(Error::invalid("path", message));
                };
                match values.remove(key).ok_or_else(missing)? {
                    Value::String(text) => Secret::from(text),
                    other => Secret::from(other.to_string()),
                }
            }
            None => value,
        };
        if value.expose().is_empty() {
            return Err(missing());
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const SECRET: &str = "client-hunter2";
    const TOKEN: &str = "token-hunter3";

    fn settings(url: &str) -> Settings {
        Settings::from([
            ("url".into(), Secret::from(url)),
            ("tenant_id".into(), Secret::from("my-tenant")),
            ("client_id".into(), Secret::from("my-app")),
            ("client_secret".into(), Secret::from(SECRET)),
        ])
    }

    fn vault(server: &MockServer) -> AzureKeyVault {
        let mut vault = AzureKeyVault::new(settings("https://a.vault.azure.net")).unwrap();
        vault.url = Url::parse(&server.uri()).unwrap();
        vault.login = Url::parse(&server.uri()).unwrap();
        vault
    }

    async fn signing_in() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/my-tenant/oauth2/v2.0/token"))
            .and(body_string_contains("grant_type=client_credentials"))
            .and(body_string_contains("client_id=my-app"))
            .and(body_string_contains("client_secret=client-hunter2"))
            .and(body_string_contains("scope=https%3A%2F%2Fvault.azure.net%2F.default"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "token_type": "Bearer", "expires_in": 3599, "access_token": TOKEN,
            })))
            .mount(&server)
            .await;
        server
    }

    async fn holding(value: &str) -> MockServer {
        let server = signing_in().await;
        Mock::given(method("GET"))
            .and(path("/secrets/shop"))
            .and(query_param("api-version", "2025-07-01"))
            .and(header("authorization", "Bearer token-hunter3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": value })))
            .mount(&server)
            .await;
        server
    }

    /// The error as it could reach a person or a log.
    fn shown(error: &Error) -> String {
        format!("{error} {error:?} {}", error.public_message())
    }

    fn assert_no_secret(error: &Error) {
        for secret in [SECRET, TOKEN, "stored-value"] {
            assert!(!shown(error).contains(secret), "{error:?}");
        }
    }

    #[tokio::test]
    async fn azure_works_against_a_stand_in() {
        let server = holding("postgres://db").await;
        let value = vault(&server).read("shop").await.unwrap();
        assert_eq!(value.expose(), "postgres://db");
    }

    #[tokio::test]
    async fn a_name_picks_one_value_of_json() {
        let server = holding(r#"{"URL":"postgres://db","PORT":5432}"#).await;
        let vault = vault(&server);
        assert_eq!(vault.read("shop#URL").await.unwrap().expose(), "postgres://db");
        assert_eq!(vault.read("shop#PORT").await.unwrap().expose(), "5432");
        assert_eq!(vault.read("shop#NOPE").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn a_name_for_plain_text_is_explained_without_the_value() {
        let server = holding("stored-value").await;
        let error = vault(&server).read("shop#URL").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert_no_secret(&error);
    }

    #[tokio::test]
    async fn a_missing_or_empty_secret_is_not_found() {
        let server = holding("").await;
        let vault = vault(&server);
        for path in ["shop", "other"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "not_found", "{path}");
        }
    }

    #[tokio::test]
    async fn a_path_that_is_not_a_name_is_not_sent() {
        let server = MockServer::start().await;
        let vault = vault(&server);
        for path in ["", "..", "a/b", "shop?x=1", "#URL"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn azure_explains_a_refusal() {
        for status in [400, 401, 403] {
            let server = MockServer::start().await;
            let body = json!({ "error_description": format!("AADSTS7000215 {SECRET}") });
            Mock::given(any())
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let error = vault(&server).read("shop").await.unwrap_err();
            assert!(error.public_message().contains("Azure Key Vault"), "{error}");
            assert_no_secret(&error);
        }
    }

    #[tokio::test]
    async fn a_vault_error_that_repeats_the_token_does_not_show_it() {
        let server = signing_in().await;
        // Long enough that cutting the message would leave a part of the token.
        let message = format!("{}{TOKEN}", "x".repeat(290));
        let body: Value = json!({ "error": { "message": message } });
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(400).set_body_json(body))
            .mount(&server)
            .await;
        let error = vault(&server).read("shop").await.unwrap_err();
        assert!(!shown(&error).contains("token-"), "{error}");
    }

    #[tokio::test]
    async fn an_unknown_tenant_is_not_a_missing_secret() {
        let server = MockServer::start().await;
        let error = vault(&server).read("shop").await.unwrap_err();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "tenant_id"), "{error}");
    }

    #[test]
    fn a_vault_address_without_https_is_refused() {
        let error = AzureKeyVault::new(settings("http://a.vault.azure.net")).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{error}");
    }

    #[tokio::test]
    async fn pasted_spaces_around_the_ids_do_not_matter() {
        let server = holding("postgres://db").await;
        let mut settings = settings("https://a.vault.azure.net");
        settings.insert("tenant_id".into(), Secret::from(" my-tenant "));
        settings.insert("client_id".into(), Secret::from(" my-app "));
        let mut vault = AzureKeyVault::new(settings).unwrap();
        vault.url = Url::parse(&server.uri()).unwrap();
        vault.login = vault.url.clone();
        assert_eq!(vault.read("shop").await.unwrap().expose(), "postgres://db");
    }

    #[test]
    fn azure_opens_from_its_settings() {
        crate::open::<dyn SecretStore>("azure_key_vault", settings("https://a.vault.azure.net"))
            .unwrap();
    }
}
