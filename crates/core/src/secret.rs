use std::fmt;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, Generate, Payload},
};
use anyhow::{Context, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize, Serializer};

use crate::Result;

// Podnest itself runs on Linux. The program `podnest` also runs on Windows, where a file cannot be made
// private this way, and it needs no key.
#[cfg(unix)]
mod key_file;

/// A value that must not be seen. It prints and serializes as `***`.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("***")
    }
}

/// Keeps the real value of a `Secret` field when its struct is serialized.
///
/// Only for data that is sealed right after, such as the arguments of an action:
/// `#[serde(with = "podnest_core::secret::for_sealing")] value: Secret`. Without it, the saved
/// arguments would hold `***`, and approving or undoing the change would write that.
pub mod for_sealing {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Secret;

    pub fn serialize<S: Serializer>(value: &Secret, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value.expose())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Secret, D::Error> {
        Secret::deserialize(deserializer)
    }
}

const VERSION: &str = "v1:";
const NONCE_BYTES: usize = 12;

/// Encrypts values for the database with AES-256-GCM, using a key kept in a file outside it.
pub struct SecretBox(Aes256Gcm);

impl SecretBox {
    /// Encrypts a value for one place, named `<table>:<id>`. It cannot be opened in any other
    /// place, so a value copied to another row is useless.
    pub fn seal(&self, plain: &[u8], place: &str) -> Result<String> {
        let nonce = Nonce::generate();
        let payload = Payload { msg: plain, aad: place.as_bytes() };
        let sealed = self.0.encrypt(&nonce, payload).map_err(|_| anyhow!("could not encrypt"))?;
        Ok(format!("{VERSION}{}", BASE64_STANDARD.encode([nonce.as_slice(), &sealed].concat())))
    }

    pub fn open(&self, sealed: &str, place: &str) -> Result<Vec<u8>> {
        let bytes = sealed
            .strip_prefix(VERSION)
            .and_then(|text| BASE64_STANDARD.decode(text).ok())
            .filter(|bytes| bytes.len() > NONCE_BYTES)
            .with_context(|| format!("the sealed value of {place} is damaged"))?;
        let (nonce, sealed) = bytes.split_at(NONCE_BYTES);
        let nonce = Nonce::try_from(nonce).map_err(|_| anyhow!("wrong nonce length"))?;
        let payload = Payload { msg: sealed, aad: place.as_bytes() };
        let plain = self.0.decrypt(&nonce, payload).map_err(|_| {
            anyhow!("the sealed value of {place} does not open with this key in this place")
        })?;
        Ok(plain)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{os::unix::fs::PermissionsExt, path::Path};

    use super::*;

    fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        (dir, path)
    }

    #[test]
    fn sealed_value_opens_only_in_its_place() {
        let (_dir, path) = tmp();
        let b = SecretBox::load_or_create(&path).unwrap();
        let s = b.seal(b"hunter2", "env_vars:env_1").unwrap();
        assert!(s.starts_with("v1:"));
        assert!(!s.contains("hunter2"));
        assert_eq!(b.open(&s, "env_vars:env_1").unwrap(), b"hunter2");
        assert!(b.open(&s, "env_vars:env_2").is_err());
    }

    #[test]
    fn the_same_value_seals_differently_each_time() {
        let (_dir, path) = tmp();
        let b = SecretBox::load_or_create(&path).unwrap();
        assert_ne!(b.seal(b"x", "a:1").unwrap(), b.seal(b"x", "a:1").unwrap());
    }

    #[test]
    fn a_damaged_value_is_an_error_and_not_a_crash() {
        let (_dir, path) = tmp();
        let b = SecretBox::load_or_create(&path).unwrap();
        for bad in ["", "v1:", "v1:AAAA", "v1:not base64!", "v2:AAAA", "hunter2"] {
            let error = b.open(bad, "a:1").unwrap_err().to_string();
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn the_key_is_kept_between_starts() {
        let (_dir, path) = tmp();
        let sealed = SecretBox::load_or_create(&path).unwrap().seal(b"x", "a:1").unwrap();
        assert_eq!(SecretBox::load_or_create(&path).unwrap().open(&sealed, "a:1").unwrap(), b"x");
    }

    #[test]
    fn two_programs_starting_at_once_share_one_key() {
        for _ in 0..50 {
            let (_dir, path) = tmp();
            let boxes: Vec<SecretBox> = std::thread::scope(|s| {
                let starts: Vec<_> =
                    (0..4).map(|_| s.spawn(|| SecretBox::load_or_create(&path).unwrap())).collect();
                starts.into_iter().map(|t| t.join().unwrap()).collect()
            });
            let sealed = boxes[0].seal(b"x", "a:1").unwrap();
            assert!(boxes.iter().all(|b| b.open(&sealed, "a:1").is_ok()));
        }
    }

    #[test]
    fn a_damaged_key_file_is_refused_and_kept() {
        let (_dir, path) = tmp();
        std::fs::write(&path, "short").unwrap();
        assert!(SecretBox::load_or_create(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "short");
    }

    #[test]
    fn key_file_is_private() {
        let (dir, path) = tmp();
        SecretBox::load_or_create(&path).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        // Nothing else was left behind that could hold the key.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        SecretBox::load_or_create(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn secrets_do_not_print() {
        let s = Secret::from("hunter2");
        assert_eq!(format!("{s:?}"), "***");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"***\"");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn a_secret_can_be_read_from_json() {
        let s: Secret = serde_json::from_str("\"hunter2\"").unwrap();
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn a_field_marked_for_sealing_keeps_its_value() {
        #[derive(Serialize, Deserialize)]
        struct Args {
            #[serde(with = "crate::secret::for_sealing")]
            value: Secret,
        }
        let json = serde_json::to_string(&Args { value: Secret::from("hunter2") }).unwrap();
        assert_eq!(serde_json::from_str::<Args>(&json).unwrap().value.expose(), "hunter2");
    }
}
