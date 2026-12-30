//! A logo, kept as a `data:` address in one setting.

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LARGEST: usize = 256 * 1024;

/// A picture that cannot run scripts. SVG can, so it is not one of the kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logo {
    /// Such as `image/png`. Found by looking into the file, and never something else.
    pub kind: &'static str,
    pub bytes: Vec<u8>,
}

impl Logo {
    /// Reads `data:image/png;base64,…` and refuses everything that is not a safe picture.
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = || {
            let message =
                "The logo must be a PNG, JPEG or WebP picture, as data:image/png;base64,…";
            Error::invalid("logo", message)
        };
        let (said, data) = text
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .ok_or_else(wrong)?;
        // Checked before decoding too, so that a huge text costs nothing.
        let too_large = || Error::invalid("logo", "The logo is larger than 256 KB.");
        if data.len() > LARGEST.div_ceil(3) * 4 {
            return Err(too_large());
        }
        let bytes = BASE64_STANDARD.decode(data).map_err(|_| wrong())?;
        if bytes.len() > LARGEST {
            return Err(too_large());
        }
        match kind_of(&bytes) {
            Some(kind) if kind == said => Ok(Self { kind, bytes }),
            _ => Err(wrong()),
        }
    }

    /// Changes whenever the picture does.
    pub fn version(&self) -> String {
        Sha256::digest(&self.bytes).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
    }

    /// For the audit log, which must not hold every old picture forever.
    pub(super) fn describe(&self) -> Value {
        json!({ "kind": self.kind, "bytes": self.bytes.len(), "version": self.version() })
    }
}

fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}
