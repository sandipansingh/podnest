//! Companies and programs that answer with an AI model.

use async_trait::async_trait;
use podnest_core::{Result, Secret};
use url::Url;

automod::dir!("src/ai");
crate::integration!(Ai, AiProvider);

#[async_trait]
pub trait AiProvider: Send + Sync {
    /// Where to send questions, in the form of OpenAI's "chat completions". They all take it.
    ///
    /// Connect only as `network::Reach` allows, because a person may have typed the address.
    fn chat(&self) -> Chat;

    /// The names of the models that this account may use, as `chat` wants them. Models that surely
    /// cannot use tools are left out. It costs nothing, and fails if the key is wrong.
    async fn models(&self) -> Result<Vec<String>>;
}

#[derive(Clone, Debug)]
pub struct Chat {
    /// Without `/chat/completions` and without a `/` at the end.
    pub url: Url,
    /// Goes along as `Authorization: Bearer`. A model on an own server often needs none.
    pub key: Option<Secret>,
    /// More headers that the provider wants, each a name and a value.
    pub headers: Vec<(String, Secret)>,
}
