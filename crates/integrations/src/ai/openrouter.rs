//! OpenRouter, which passes questions on to many others:
//! <https://openrouter.ai/docs/api_reference/overview>

use podnest_core::Result;

use super::{
    AiProvider,
    compatible::{Compatible, List},
};
use crate::{Field, Label, Provider, Settings};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "openrouter",
        name: "OpenRouter",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_key",
            "API key",
            "Create one at openrouter.ai under Keys. You can set a limit for what it may spend.",
        )],
        open: |settings| Ok(Box::new(open(settings, "https://openrouter.ai/api/v1")?)),
    }
}

fn open(settings: Settings, url: &str) -> Result<Compatible> {
    // The list of all models needs no key, so it would not show that a key is wrong.
    let list = List { path: &["models", "user"], ..List::default() };
    Ok(Compatible::at("OpenRouter", url, settings)?.listing(list))
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    #[tokio::test]
    async fn only_models_that_can_use_tools_are_listed() {
        let server = MockServer::start().await;
        let body = json!({ "data": [
            { "id": "a/tools", "supported_parameters": ["max_tokens", "tools"] },
            { "id": "a/none", "supported_parameters": ["max_tokens"] },
        ] });
        Mock::given(method("GET"))
            .and(path("/api/v1/models/user"))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let settings = Settings::from([("api_key".into(), Secret::from("hunter2"))]);
        let ai = open(settings, &format!("{}/api/v1", server.uri())).unwrap();
        assert_eq!(ai.models().await.unwrap(), ["a/tools"]);
    }
}
