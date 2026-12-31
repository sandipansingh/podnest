//! Any address that takes the requests of OpenAI, such as Ollama, vLLM or LM Studio on an own
//! server: <https://docs.ollama.com/api/openai-compatibility>
//!
//! `Compatible` is also what the companies here are.

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::{AiProvider, Chat};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "compatible",
        name: "Other AI provider",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "Where it takes requests in the form of OpenAI, such as https://ai.example.com/v1. \
                 For Ollama on your own server, http://10.0.0.5:11434/v1.",
            ),
            Field::secret("api_key", "API key", "Leave empty if your own server needs none.")
                .optional(),
        ],
        open: |settings| {
            let url = own_address(&settings)?;
            Ok(Box::new(Compatible::new("Your AI provider", url, settings)?))
        },
    }
}

/// One account at a provider that takes the requests of OpenAI.
pub(super) struct Compatible {
    http: Http,
    chat: Chat,
    list: List,
}

/// How a provider lists its models, where it differs from OpenAI.
pub(super) struct List {
    pub(super) path: &'static [&'static str],
    pub(super) query: &'static [(&'static str, &'static str)],
    pub(super) headers: &'static [(&'static str, &'static str)],
}

impl Default for List {
    fn default() -> Self {
        Self { path: &["models"], query: &[], headers: &[] }
    }
}

#[derive(Deserialize)]
struct Models {
    data: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    // Everybody writes something else here, or nothing.
    #[serde(default)]
    capabilities: Value,
    #[serde(default)]
    supported_parameters: Value,
}

impl Model {
    /// Mistral and OpenRouter say it. For the others nobody knows.
    fn may_use_tools(&self) -> bool {
        let parameters = self.supported_parameters.as_array();
        self.capabilities["function_calling"] != false
            && parameters.is_none_or(|all| all.iter().any(|one| one == "tools"))
    }
}

impl Compatible {
    pub(super) fn new(name: &'static str, url: Url, mut settings: Settings) -> Result<Self> {
        // Trimmed first, so that the value hidden from errors is the one that is sent.
        if let Some(key) = settings.get_mut("api_key") {
            *key = Secret::from(key.expose().trim());
        }
        let key = settings.optional("api_key");
        Ok(Self {
            http: Http::new(name, &settings)?,
            chat: Chat { url, key },
            list: List::default(),
        })
    }

    /// For a company with one fixed address.
    pub(super) fn at(name: &'static str, url: &str, settings: Settings) -> Result<Self> {
        Self::new(name, Url::parse(url).internal()?, settings)
    }

    pub(super) fn listing(self, list: List) -> Self {
        Self { list, ..self }
    }
}

#[async_trait]
impl AiProvider for Compatible {
    fn chat(&self) -> Chat {
        self.chat.clone()
    }

    async fn models(&self) -> Result<Vec<String>> {
        let url = join(&self.chat.url, self.list.path.iter().copied())?;
        let mut request = self.http.get(url).query(self.list.query);
        for (name, value) in self.list.headers {
            request = request.header(*name, *value);
        }
        if let Some(key) = &self.chat.key {
            request = request.bearer_auth(key.expose());
        }
        let models = self.http.json::<Models>(request).await?.data;
        let mut seen = BTreeSet::new();
        let usable = models.into_iter().filter(|model| model.may_use_tools());
        Ok(usable.map(|model| model.id).filter(|id| seen.insert(id.clone())).collect())
    }
}

fn own_address(settings: &Settings) -> Result<Url> {
    let wrong = |message: &str| Err(Error::invalid("url", message));
    let mut url = settings.url("url")?;
    if !url.username().is_empty() || url.password().is_some() {
        return wrong("Put the key into its own field, not into the address.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return wrong("The address must end with a path, such as /v1.");
    }
    // A model in the owner's own network often has no certificate.
    if url.scheme() == "http" && !settings.reach.first_team {
        return wrong(
            "The address must start with https://, or others could read the key on the way.",
        );
    }
    // People copy the whole address from an example.
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/chat/completions").unwrap_or(path).to_owned();
    url.set_path(&path);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{open, providers};

    fn settings(values: &[(&str, &str)]) -> Settings {
        values.iter().map(|(id, value)| ((*id).to_owned(), Secret::from(*value))).collect()
    }

    fn own(url: &str) -> Result<Box<dyn AiProvider>> {
        open("compatible", settings(&[("url", url), ("api_key", " hunter2\n")]))
    }

    async fn answering(status: u16, body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn the_models_of_an_account_are_listed() {
        let model = |id: &str| json!({ "id": id, "object": "model" });
        let no_tools = json!({ "id": "embed", "capabilities": { "function_calling": false } });
        let tools = json!({ "id": "large", "capabilities": { "function_calling": true } });
        let other = json!({ "id": "own", "capabilities": ["completion"] });
        let data = [model("small"), no_tools, tools, other, model("small")];
        let server = answering(200, json!({ "object": "list", "data": data })).await;
        let ai = own(&format!("{}/v1/", server.uri())).unwrap();
        assert_eq!(ai.models().await.unwrap(), ["small", "large", "own"]);
        let sent = &server.received_requests().await.unwrap()[0];
        assert_eq!(sent.headers["authorization"], "Bearer hunter2");
    }

    #[tokio::test]
    async fn an_own_server_may_need_no_key() {
        let server = answering(200, json!({ "data": [{ "id": "small" }] })).await;
        let url = format!("{}/v1", server.uri());
        let ai = open::<dyn AiProvider>("compatible", settings(&[("url", &url)])).unwrap();
        assert_eq!(ai.models().await.unwrap(), ["small"]);
        assert!(ai.chat().key.is_none());
        let sent = &server.received_requests().await.unwrap()[0];
        assert!(!sent.headers.contains_key("authorization"));
    }

    #[tokio::test]
    async fn a_wrong_key_is_explained_without_showing_it() {
        let server = answering(401, json!({ "error": { "message": "bad key hunter2" } })).await;
        let error = own(&format!("{}/v1", server.uri())).unwrap().models().await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[test]
    fn an_address_is_understood_however_it_is_copied() {
        for typed in [
            "https://ai.example.com/v1",
            " https://ai.example.com/v1/ ",
            "https://ai.example.com/v1/chat/completions",
        ] {
            let chat = own(typed).unwrap().chat();
            assert_eq!(chat.url.as_str(), "https://ai.example.com/v1", "{typed}");
            assert_eq!(chat.key.unwrap().expose(), "hunter2");
        }
    }

    #[test]
    fn a_wrong_address_is_explained() {
        for typed in ["ai.example.com", "https://a:b@ai.example.com/v1", "https://a.example/v1?k=1"]
        {
            let error = own(typed).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{typed}");
        }
    }

    #[test]
    fn a_key_without_encryption_is_only_for_the_first_teams_own_network() {
        let url = settings(&[("url", "http://ai.example.com/v1"), ("api_key", "hunter2")]);
        assert!(own_address(&url.clone().real(true)).is_ok());
        let error = own_address(&url.real(false)).unwrap_err();
        assert!(error.public_message().contains("https://"), "{error}");
    }

    #[test]
    fn each_company_has_its_address() {
        let address = |id: &str| {
            let ai = open::<dyn AiProvider>(id, settings(&[("api_key", "hunter2")])).unwrap();
            ai.chat().url.to_string()
        };
        for (id, url) in [
            ("anthropic", "https://api.anthropic.com/v1"),
            ("google_gemini", "https://generativelanguage.googleapis.com/v1beta/openai"),
            ("mistral", "https://api.mistral.ai/v1"),
            ("openai", "https://api.openai.com/v1"),
            ("openrouter", "https://openrouter.ai/api/v1"),
        ] {
            assert_eq!(address(id), url);
        }
        assert_eq!(providers::<dyn AiProvider>().count(), 6);
    }
}
