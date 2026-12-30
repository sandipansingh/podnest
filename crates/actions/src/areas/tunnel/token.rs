//! The token of a tunnel, as Cloudflare shows it.

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;

#[derive(Deserialize)]
struct Token {
    #[serde(rename = "a")]
    account: String,
    #[serde(rename = "t")]
    tunnel: String,
    #[serde(rename = "s")]
    secret: String,
}

/// Finds the token in what a person pasted. Cloudflare shows it only as the end of a command.
pub fn find(pasted: &Secret) -> Result<Secret> {
    let word = pasted.expose().split_whitespace().next_back().unwrap_or_default();
    let token = BASE64_STANDARD.decode(word).ok();
    let token = token.and_then(|json| serde_json::from_slice::<Token>(&json).ok());
    match token {
        Some(Token { account, tunnel, secret })
            if ![&account, &tunnel, &secret].iter().any(|part| part.is_empty()) =>
        {
            Ok(word.into())
        }
        _ => Err(Error::invalid(
            "token",
            "This is not the token of a tunnel. At Cloudflare, open the tunnel and copy the whole \
             command that installs it.",
        )),
    }
}
