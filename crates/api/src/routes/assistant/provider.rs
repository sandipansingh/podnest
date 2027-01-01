//! Asks the AI provider. Most of them, and the programs that run a model on an own server, take
//! requests in the form of OpenAI's "chat completions".

use std::time::Duration;

use podnest_actions::areas::assistant::Account;
use podnest_core::{Error, Result, Secret};
use podnest_integrations::network::{Reach, Unreachable};
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

/// More than the longest answers of today's models.
const MOST_BYTES: usize = 256 << 10;

pub struct Provider {
    client: Client,
    url: Url,
    pub account: Account,
    reach: Reach,
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Box<RawValue>,
}

impl Provider {
    pub fn new(account: Account, reach: Reach) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            // Some models think for long before they answer.
            .timeout(Duration::from_secs(180))
            // Following one could hand the key to somebody else, or lead into this network.
            .redirect(Policy::none());
        let client = reach.guard(client).build().map_err(|error| Error::Internal(error.into()))?;
        let url = Url::parse(&format!("{}/chat/completions", account.url))
            .map_err(|_| Error::conflict("The address of the AI provider is wrong."))?;
        Ok(Self { client, url, account, reach })
    }

    /// The model's next message, exactly as it came. Some providers want it back like that.
    pub async fn next(&self, messages: &[Box<RawValue>], tools: &[Value]) -> Result<Box<RawValue>> {
        if let Err(error) = self.reach.check_url(&self.url) {
            return Err(refused(error));
        }
        let body = json!({ "model": self.account.model, "messages": messages, "tools": tools });
        let mut request = self.client.post(self.url.clone());
        for (name, value) in &self.account.headers {
            request = request.header(name, value.expose());
        }
        let key = self.account.key.expose();
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
        let mut answer = request.json(&body).send().await.map_err(|error| failed(&error))?;
        let status = answer.status();
        let mut bytes = Vec::new();
        while let Some(piece) = answer.chunk().await.map_err(|error| failed(&error))? {
            bytes.extend_from_slice(&piece);
            if bytes.len() > MOST_BYTES {
                return Err(Error::conflict("The answer of the AI provider is too long."));
            }
        }
        if !status.is_success() {
            return Err(self.explain(status, &bytes));
        }
        let completion: Option<Completion> = serde_json::from_slice(&bytes).ok();
        let message = completion.and_then(|done| done.choices.into_iter().next());
        let message = message.map(|choice| choice.message);
        message.filter(|message| message.get().starts_with('{')).ok_or_else(|| {
            Error::conflict(
                "The AI provider gave an answer that Podnest does not understand. Check the \
                 address. It must take \"chat completions\" as OpenAI does.",
            )
        })
    }

    fn explain(&self, status: StatusCode, body: &[u8]) -> Error {
        Error::conflict(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                "The AI provider refused the key. Enter it again.".to_owned()
            }
            StatusCode::TOO_MANY_REQUESTS => {
                "The AI provider wants fewer requests, or the account there has no money left."
                    .to_owned()
            }
            _ if status.is_redirection() => {
                "The AI provider sent Podnest to another address. Enter the final one.".to_owned()
            }
            _ => match self.words(body) {
                Some(words) => format!("The AI provider answered: {words}"),
                None => format!("The AI provider answered with the error {}.", status.as_u16()),
            },
        })
    }

    /// The provider's own words, but only for the first team. Any other could use them to read what
    /// Podnest can reach and they cannot.
    fn words(&self, body: &[u8]) -> Option<String> {
        if !self.reach.first_team {
            return None;
        }
        let body: Value = serde_json::from_slice(body).ok()?;
        let places = ["/error/message", "/message", "/error"];
        let words = places.iter().find_map(|place| body.pointer(place)?.as_str())?;
        let headers = self.account.headers.iter().map(|(_, value)| value);
        let secrets = headers.chain([&self.account.key]).map(Secret::expose);
        let words = secrets
            .filter(|secret| !secret.is_empty())
            .fold(words.to_owned(), |words, secret| words.replace(secret, "***"));
        Some(words.chars().take(300).collect())
    }
}

fn refused(error: Unreachable) -> Error {
    error
        .refusal("The AI provider")
        .unwrap_or_else(|| Error::conflict("The AI provider could not be reached."))
}

/// The address is left out, because people could have put a key into it.
fn failed(error: &reqwest::Error) -> Error {
    if let Some(error) = Unreachable::within(error) {
        return refused(error);
    }
    Error::conflict(if error.is_timeout() {
        "The AI provider did not answer in time."
    } else {
        "The AI provider could not be reached. Check the address."
    })
}
