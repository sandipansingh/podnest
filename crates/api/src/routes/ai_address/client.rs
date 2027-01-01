//! An AI app that registered. Everybody may register, so nothing of it is saved: the ID that the app
//! gets holds its name and addresses. It proves nothing, and needs to prove nothing. What counts is
//! that the person sees where the access goes, and that it goes nowhere else.

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use url::Url;

/// It stands in an address, so it has to stay short.
const LONGEST: usize = 4096;
const MOST_ADDRESSES: usize = 10;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub name: String,
    pub back: Vec<String>,
}

impl Client {
    /// Nothing if one of the addresses may not be used.
    pub fn new(name: String, back: Vec<String>) -> Option<Self> {
        let fine = !back.is_empty()
            && back.len() <= MOST_ADDRESSES
            && back.iter().all(|one| address(one).is_some());
        fine.then_some(Self { name, back }).filter(|client| client.id().len() <= LONGEST)
    }

    pub fn id(&self) -> String {
        let text = serde_json::to_vec(self).expect("a name and addresses are JSON");
        BASE64_URL_SAFE_NO_PAD.encode(text)
    }

    pub fn read(id: &str) -> Option<Self> {
        if id.len() > LONGEST {
            return None;
        }
        let Self { name, back } =
            serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(id).ok()?).ok()?;
        // Somebody could have made the ID by hand.
        Self::new(super::name_of(Some(name)), back)
    }

    /// The address to go back to, if it is one of those that were registered.
    pub fn back(&self, asked: &str) -> Option<Url> {
        let url = address(asked)?;
        let fits = |known: &String| {
            known == asked
                || address(known).is_some_and(|mut known| {
                    // A program takes whatever port is free.
                    is_loopback(&known) && known.set_port(url.port()).is_ok() && known == url
                })
        };
        self.back.iter().any(fits).then_some(url)
    }
}

/// `https`, or `http` on the person's own computer. Anything else could run code in the browser or
/// be read on the way.
fn address(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    let fine = (url.scheme() == "https" || url.scheme() == "http" && is_loopback(&url))
        && url.host_str().is_some()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    fine.then_some(url)
}

pub fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}
