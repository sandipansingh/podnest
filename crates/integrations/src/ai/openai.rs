//! OpenAI: <https://developers.openai.com/api/reference/resources/models/methods/list>

use super::{AiProvider, compatible::Compatible};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn AiProvider> {
        id: "openai",
        name: "OpenAI",
        label: Label::Experimental,
        fields: &[Field::secret("api_key", "API key", "Create one at platform.openai.com under API keys.")],
        open: |settings| Ok(Box::new(Compatible::at("OpenAI", "https://api.openai.com/v1", settings)?)),
    }
}
