//! Accounts from elsewhere that a person can sign in with.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, secret::for_sealing};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

automod::dir!("src/sign_in");
crate::integration!(SignIn, SignInProvider);

#[async_trait]
pub trait SignInProvider: Send + Sync {
    /// Prepares one sign-in. `redirect` is Podnest's own address that the provider sends the
    /// person back to.
    async fn start(&self, redirect: &str) -> Result<SignInStart>;

    /// Finds out who signed in. Use PKCE, and a nonce if the provider has one.
    async fn finish(&self, callback: &Callback) -> Result<Profile>;
}

#[derive(Clone, Debug)]
pub struct SignInStart {
    /// The provider's page to send the person to.
    pub url: String,
    /// What the callback needs. Tie it to the person's browser, use it once, and drop it after 10
    /// minutes.
    pub kept: Kept,
}

/// Serializing this writes the real values, so seal the result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Kept {
    #[serde(with = "for_sealing")]
    pub state: Secret,
    #[serde(with = "for_sealing")]
    pub nonce: Secret,
    /// The secret half of PKCE.
    #[serde(with = "for_sealing")]
    pub verifier: Secret,
    pub redirect: String,
}

/// The person came back from the provider. It can only be made with the right state.
#[derive(Clone, Debug)]
pub struct Callback {
    code: Secret,
    kept: Kept,
}

impl Callback {
    /// `code` and `state` are what the provider added to the address. A wrong state means that
    /// somebody else's sign-in was slipped to this person, so it is refused.
    pub fn new(code: Secret, state: &Secret, kept: Kept) -> Result<Self> {
        // Comparing hashes tells nothing about the value through the time it takes.
        let hash = |secret: &Secret| Sha256::digest(secret.expose());
        if kept.state.expose().is_empty() || hash(state) != hash(&kept.state) {
            return Err(Error::invalid("state", "This sign-in is too old. Please start again."));
        }
        Ok(Self { code, kept })
    }

    pub fn code(&self) -> &Secret {
        &self.code
    }

    pub fn kept(&self) -> &Kept {
        &self.kept
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The provider's id for the person, which never changes. An email address is not one.
    pub subject: String,
    pub email: Option<String>,
    /// Whether the provider checked that the email belongs to the person. If it does not say so,
    /// this is false. Never connect a person to an existing user by an email that is not verified.
    pub email_verified: bool,
    pub name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(state: &str) -> Kept {
        Kept {
            state: Secret::from(state),
            nonce: Secret::from("n"),
            verifier: Secret::from("v"),
            redirect: "https://deploy.example.com/callback".into(),
        }
    }

    #[test]
    fn a_callback_needs_the_right_state() {
        let code = || Secret::from("code");
        assert!(Callback::new(code(), &Secret::from("abc"), kept("abc")).is_ok());
        assert!(Callback::new(code(), &Secret::from("abd"), kept("abc")).is_err());
        assert!(Callback::new(code(), &Secret::from(""), kept("")).is_err());
    }

    #[test]
    fn what_is_kept_survives_being_saved() {
        let json = serde_json::to_string(&kept("abc")).unwrap();
        let read: Kept = serde_json::from_str(&json).unwrap();
        assert_eq!(read.state.expose(), "abc");
        assert_eq!(read.verifier.expose(), "v");
        assert!(!format!("{read:?}").contains("abc"));
    }
}
