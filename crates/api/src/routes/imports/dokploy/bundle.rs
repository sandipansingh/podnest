//! Opens a Dokploy project export, the `.dokploy` file.
//!
//! The format is the one of Dokploy's `packages/server/src/services/project-export-import`
//! (Apache 2.0, see THIRD_PARTY.md): JSON, packed with gzip and sealed with AES-256-GCM. The key
//! comes from the passphrase through scrypt.

use std::{fmt, io::Read};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, OrInternal, Result, Secret};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};

use super::describe::Export;

const FORMAT: &str = "dokploy-project-export";
const VERSION: u64 = 1;
/// A small file can unpack to an endless one, and JSON takes up to 45 times its size in memory.
/// Real exports are far below this.
const LARGEST: u64 = 2 * 1024 * 1024;

/// What is in the file, as JSON or still as text. Everything else in it is skipped, not kept.
pub enum Bundle {
    Text(String),
    Json(Envelope),
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Envelope {
    format: Option<String>,
    format_version: Option<u64>,
    kdf: Kdf,
    iv: String,
    tag: String,
    data: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Kdf {
    salt: String,
}

impl<'de> Deserialize<'de> for Bundle {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Either;

        impl<'de> Visitor<'de> for Either {
            type Value = Bundle;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("the content of a .dokploy file")
            }

            fn visit_str<E>(self, text: &str) -> Result<Bundle, E> {
                Ok(Bundle::Text(text.to_owned()))
            }

            fn visit_string<E>(self, text: String) -> Result<Bundle, E> {
                Ok(Bundle::Text(text))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Bundle, A::Error> {
                Envelope::deserialize(MapAccessDeserializer::new(map)).map(Bundle::Json)
            }
        }

        from.deserialize_any(Either)
    }
}

/// This takes about a tenth of a second and 32 MB, so do not run it where other requests wait.
pub fn open(file: Bundle, passphrase: &Secret) -> Result<Export> {
    let wrong = || Error::invalid("export", "This is not a project export of Dokploy.");
    let sealed = match file {
        Bundle::Text(text) => serde_json::from_str(&text).map_err(|_| wrong())?,
        Bundle::Json(sealed) => sealed,
    };
    if sealed.format.as_deref() != Some(FORMAT) {
        return Err(wrong());
    }
    if sealed.format_version != Some(VERSION) {
        let message = "This export has a newer format, which Podnest cannot read yet.";
        return Err(Error::invalid("export", message));
    }
    let bytes = |text: &str| BASE64_STANDARD.decode(text).map_err(|_| wrong());

    let mut key = [0; 32];
    let params = scrypt::Params::new(15, 8, 1).internal()?;
    scrypt::scrypt(passphrase.expose().as_bytes(), &bytes(&sealed.kdf.salt)?, &params, &mut key)
        .internal()?;
    let nonce = Nonce::try_from(&bytes(&sealed.iv)?[..]).map_err(|_| wrong())?;
    let msg = [bytes(&sealed.data)?, bytes(&sealed.tag)?].concat();
    let aad = format!("{FORMAT}:{VERSION}");
    let packed = Aes256Gcm::new_from_slice(&key)
        .internal()?
        .decrypt(&nonce, Payload { msg: &msg, aad: aad.as_bytes() })
        .map_err(|_| {
            let message = "The file does not open with this passphrase, or it is damaged.";
            Error::invalid("passphrase", message)
        })?;

    let mut json = Vec::new();
    let mut unpack = flate2::read::GzDecoder::new(&packed[..]).take(LARGEST + 1);
    unpack.read_to_end(&mut json).map_err(|_| wrong())?;
    if json.len() as u64 > LARGEST {
        return Err(Error::invalid("export", "This export is larger than 2 MB."));
    }
    // The cause could quote a password, so it is not passed on.
    serde_json::from_slice(&json).map_err(|_| wrong())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// `sample.json`, sealed with Dokploy's own code (`encryptPayload` at commit 9c7844a).
    const SAMPLE: &str = include_str!("sample.dokploy");
    const PASSPHRASE: &str = "corner shop sample";

    fn sample() -> Value {
        serde_json::from_str(SAMPLE).unwrap()
    }

    #[track_caller]
    fn refused(file: Value, passphrase: &str) -> (String, String) {
        // One that has the wrong shape is refused before.
        let Ok(file) = serde_json::from_value(file) else { return ("export".into(), "".into()) };
        match open(file, &passphrase.into()).err().expect("it opened") {
            Error::Invalid { field, message } => (field, message),
            other => panic!("{other}"),
        }
    }

    #[test]
    fn it_opens_what_dokploy_sealed() {
        for file in [SAMPLE.into(), sample()] {
            let file = serde_json::from_value(file).unwrap();
            let export = open(file, &PASSPHRASE.into()).unwrap();
            assert_eq!(export.project.text("name"), Some("Corner Shop"));
            assert_eq!(export.services.len(), 7);
        }
    }

    #[test]
    fn a_wrong_passphrase_is_named() {
        assert_eq!(refused(sample(), "wrong passphrase").0, "passphrase");
        let mut changed = sample();
        changed["tag"] = "AAAAAAAAAAAAAAAAAAAAAA==".into();
        assert_eq!(refused(changed, PASSPHRASE).0, "passphrase");
    }

    #[test]
    fn other_files_are_refused_and_do_not_crash_it() {
        for text in ["", "{}", "[]", "null", "services:\n  web:"] {
            assert_eq!(refused(text.into(), PASSPHRASE).0, "export");
        }
        for field in ["iv", "data", "kdf", "tag"] {
            for value in [Value::Null, "%".into(), "".into()] {
                let mut file = sample();
                file[field] = value;
                refused(file, PASSPHRASE);
            }
        }
        let mut newer = sample();
        newer["formatVersion"] = 2.into();
        assert!(refused(newer, PASSPHRASE).1.contains("newer"));
    }

    #[test]
    fn a_file_that_unpacks_without_end_is_stopped() {
        use std::io::Write;

        let mut pack = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        pack.write_all(&vec![b' '; LARGEST as usize + 10]).unwrap();
        let packed = pack.finish().unwrap();
        let mut key = [0; 32];
        let params = scrypt::Params::new(15, 8, 1).unwrap();
        scrypt::scrypt(PASSPHRASE.as_bytes(), b"salt", &params, &mut key).unwrap();
        let payload = Payload { msg: &packed, aad: b"dokploy-project-export:1" };
        let nonce = Nonce::try_from(&[0; 12][..]).unwrap();
        let mut sealed = Aes256Gcm::new_from_slice(&key).unwrap().encrypt(&nonce, payload).unwrap();
        let tag = sealed.split_off(sealed.len() - 16);
        let mut file = sample();
        file["kdf"]["salt"] = BASE64_STANDARD.encode(b"salt").into();
        file["iv"] = BASE64_STANDARD.encode([0; 12]).into();
        file["data"] = BASE64_STANDARD.encode(sealed).into();
        file["tag"] = BASE64_STANDARD.encode(tag).into();
        assert!(refused(file, PASSPHRASE).1.contains("2 MB"));
    }
}
