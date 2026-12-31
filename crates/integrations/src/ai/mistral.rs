//! Mistral: <https://docs.mistral.ai/api/endpoint/models>

use super::{AiProvider, compatible::Compatible};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "mistral",
        name: "Mistral",
        label: Label::Experimental,
        fields: &[Field::secret("api_key", "API key", "Create one in Mistral's console under API keys.")],
        open: |settings| Ok(Box::new(Compatible::at("Mistral", "https://api.mistral.ai/v1", settings)?)),
    }
}
