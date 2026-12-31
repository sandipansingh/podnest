//! Anthropic. Questions go to its version of OpenAI's "chat completions":
//! <https://platform.claude.com/docs/en/cli-sdks-libraries/libraries/openai-sdk>
//! <https://platform.claude.com/docs/en/api/models/list>

use podnest_core::Result;

use super::{
    AiProvider,
    compatible::{Compatible, List},
};
use crate::{Field, Label, Provider, Settings};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "anthropic",
        name: "Anthropic",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_key",
            "API key",
            "Create one at platform.claude.com under API keys. It must belong to one workspace.",
        )],
        open: |settings| Ok(Box::new(open(settings, "https://api.anthropic.com/v1")?)),
    }
}

fn open(settings: Settings, url: &str) -> Result<Compatible> {
    let list = List {
        // Otherwise it gives only the first 20.
        query: &[("limit", "1000")],
        headers: &[("anthropic-version", "2026-10-21")],
        ..List::default()
    };
    Ok(Compatible::at("Anthropic", url, settings)?.listing(list))
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    #[tokio::test]
    async fn all_models_come_at_once() {
        let server = MockServer::start().await;
        let body = json!({ "data": [{ "type": "model", "id": "claude-a", "capabilities": {
            "batch": { "supported": true } } }], "has_more": false });
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(query_param("limit", "1000"))
            .and(header("anthropic-version", "2026-10-21"))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let settings = Settings::from([("api_key".into(), Secret::from("hunter2"))]);
        let ai = open(settings, &format!("{}/v1", server.uri())).unwrap();
        assert_eq!(ai.models().await.unwrap(), ["claude-a"]);
    }
}
