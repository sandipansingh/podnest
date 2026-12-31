//! Google Gemini, in the form of OpenAI: <https://aistudio.google.com/docs/openai>

use super::{AiProvider, compatible::Compatible};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "google_gemini",
        name: "Google Gemini",
        label: Label::Experimental,
        fields: &[Field::secret("api_key", "API key", "Create one at aistudio.google.com under API keys.")],
        open: |settings| Ok(Box::new(Compatible::at("Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", settings)?)),
    }
}
