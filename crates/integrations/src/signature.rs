//! The signature that GitHub made common: `sha256=` and the HMAC-SHA256 of the body in hex.

use hmac::{Hmac, KeyInit, Mac};
use podnest_core::Secret;
use sha2::Sha256;

fn mac(secret: &Secret, body: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.expose().as_bytes())
        .expect("HMAC takes a key of any length");
    mac.update(body);
    mac
}

pub(crate) fn sign(secret: &Secret, body: &[u8]) -> String {
    format!("sha256={}", hex::encode(mac(secret, body).finalize().into_bytes()))
}

/// Compares in constant time.
pub(crate) fn is_signed(secret: &Secret, body: &[u8], signature: &str) -> bool {
    signature
        .strip_prefix("sha256=")
        .and_then(|text| hex::decode(text).ok())
        .is_some_and(|bytes| mac(secret, body).verify_slice(&bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The example in GitHub's docs, "Validating webhook deliveries".
    const SECRET: &str = "It's a Secret to Everybody";
    const SIGNATURE: &str =
        "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";

    #[test]
    fn signs_like_github() {
        assert_eq!(sign(&Secret::from(SECRET), b"Hello, World!"), SIGNATURE);
    }

    #[test]
    fn only_the_right_signature_is_accepted() {
        let secret = Secret::from(SECRET);
        assert!(is_signed(&secret, b"Hello, World!", SIGNATURE));
        assert!(!is_signed(&secret, b"Hello, World?", SIGNATURE));
        assert!(!is_signed(&Secret::from("other"), b"Hello, World!", SIGNATURE));
        for bad in ["", "sha256=", "sha256=zz", "sha256=7571", &SIGNATURE[7..]] {
            assert!(!is_signed(&secret, b"Hello, World!", bad), "{bad}");
        }
    }
}
