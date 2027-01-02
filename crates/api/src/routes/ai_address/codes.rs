//! Codes that an AI app changes into its key. They are only in memory: after a restart of `web` the
//! person starts again in the AI app.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use podnest_core::{Result, Secret};
use sha2::{Digest, Sha256};

use crate::guard;

const WORKS_FOR_MS: i64 = 60_000;

pub static CODES: LazyLock<Codes> = LazyLock::new(Codes::default);

/// Only signed-in people add to it, and nothing stays longer than a minute after the next one.
#[derive(Default)]
pub struct Codes(Mutex<HashMap<String, (i64, Given)>>);

/// What a code stands for.
pub struct Given {
    pub token: Secret,
    /// When the key ends.
    pub expires_at: Option<i64>,
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: String,
}

impl Codes {
    pub fn give(&self, given: Given, now_ms: i64) -> Result<String> {
        let code = guard::new_token("")?;
        let mut codes = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        codes.retain(|_, (ends, _)| *ends > now_ms);
        codes.insert(guard::hash_token(&code), (now_ms + WORKS_FOR_MS, given));
        Ok(code)
    }

    /// The code is gone after the first try, also after a wrong one.
    pub fn take(&self, code: &str, now_ms: i64) -> Option<Given> {
        let mut codes = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (ends, given) = codes.remove(&guard::hash_token(code))?;
        (ends > now_ms).then_some(given)
    }
}

impl Given {
    /// Whether it is the same app that asked for the code.
    pub fn is_for(&self, client_id: &str, redirect_uri: &str, verifier: &str) -> bool {
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        self.client_id == client_id
            && self.redirect_uri == redirect_uri
            && self.challenge == challenge
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_forgotten_after_a_minute() {
        let codes = Codes::default();
        let given = || Given {
            token: "pod_x".into(),
            expires_at: None,
            client_id: String::new(),
            redirect_uri: String::new(),
            challenge: String::new(),
        };
        let late = codes.give(given(), 0).unwrap();
        let unused = codes.give(given(), 0).unwrap();
        assert!(codes.take(&late, WORKS_FOR_MS).is_none());
        let code = codes.give(given(), WORKS_FOR_MS).unwrap();
        assert_eq!(codes.0.lock().unwrap().len(), 1);
        assert!(codes.take(&unused, 0).is_none());
        assert!(codes.take(&code, WORKS_FOR_MS).is_some());
    }
}
