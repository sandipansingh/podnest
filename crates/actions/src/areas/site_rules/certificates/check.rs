//! Reads a certificate and its key as people paste them.

use std::{fmt::Display, net::IpAddr};

use podnest_core::{Error, Result, Secret};
use rustls::{
    crypto::aws_lc_rs::default_provider,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    sign::CertifiedKey,
};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

/// Caddy keeps all of them in its memory.
const LONGEST: usize = 64 * 1024;
const MOST: usize = 10;

/// What a certificate says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Such as `shop.com` or `*.shop.com`, in small letters.
    pub names: Vec<String>,
    /// In milliseconds, like all times.
    pub starts_at: i64,
    pub expires_at: i64,
    /// The day it ends, such as `2027-03-31`.
    pub last_day: String,
}

impl Facts {
    /// A star stands for exactly one part of a name.
    pub fn covers(&self, host: &str) -> bool {
        let above = host.split_once('.').map(|(_, above)| above);
        self.names.iter().any(|name| match name.strip_prefix("*.") {
            Some(rest) => above == Some(rest),
            None => name == host,
        })
    }
}

/// Written anew, so that nothing gets to Caddy that is not a certificate or a key.
pub(super) struct Checked {
    pub chain: String,
    pub key: Secret,
    pub facts: Facts,
    /// Who does not trust it, and why.
    pub warning: Option<&'static str>,
}

pub(super) fn check(chain: &str, key: &Secret) -> Result<Checked> {
    let ders = read_chain(chain)?;
    let facts = facts_of(&ders[0])?;
    let key = read_key(key.expose())?;
    let pair = CertifiedKey::from_der(ders.clone(), key.clone_key(), &default_provider());
    if let Err(error) = pair.and_then(|pair| pair.keys_match()) {
        return Err(match error {
            rustls::Error::InconsistentKeys(_) => Error::invalid(
                "key",
                "This key does not belong to the certificate. If there are several certificates, \
                 the one of your domain comes first.",
            ),
            rustls::Error::InvalidCertificate(_) => not_a_certificate(),
            _ => Error::invalid(
                "key",
                "Podnest cannot use this kind of key. RSA from 2048 bits, ECDSA P-256 or P-384, \
                 and Ed25519 work.",
            ),
        });
    }
    let label = match &key {
        PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
        PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
        _ => "PRIVATE KEY",
    };
    let leaf = parse(&ders[0])?;
    let warning = if leaf.issuer() == leaf.subject() {
        Some("This certificate signed itself, so browsers warn everybody who opens the site.")
    } else if ders.len() == 1 {
        Some(
            "The certificate of who signed it is missing, so some programs will not trust it. Add \
             it below your own.",
        )
    } else {
        None
    };
    Ok(Checked {
        warning,
        chain: ders.iter().map(|der| pem("CERTIFICATE", der)).collect(),
        key: Secret::from(pem(label, key.secret_der())),
        facts,
    })
}

/// What a saved chain says.
pub fn facts(chain: &str) -> Result<Facts> {
    facts_of(&read_chain(chain)?[0])
}

fn read_chain(text: &str) -> Result<Vec<CertificateDer<'static>>> {
    if text.len() > LONGEST {
        return Err(Error::invalid("chain", "This is too long. At most 64 KB."));
    }
    let ders: std::result::Result<Vec<_>, _> =
        CertificateDer::pem_slice_iter(text.as_bytes()).collect();
    let ders = ders.map_err(|_| not_a_certificate())?;
    match ders.len() {
        0 => Err(not_a_certificate()),
        1..=MOST => Ok(ders),
        _ => Err(Error::invalid("chain", format!("At most {MOST} certificates fit in."))),
    }
}

fn read_key(text: &str) -> Result<PrivateKeyDer<'static>> {
    if text.contains("ENCRYPTED") {
        return Err(Error::invalid(
            "key",
            "This key has a password of its own. Remove it first, for example with openssl pkey \
             -in key.pem -out open.pem.",
        ));
    }
    let wrong = |_| {
        Error::invalid("key", "This is not a private key. It starts with -----BEGIN PRIVATE KEY.")
    };
    if text.len() > LONGEST {
        return Err(Error::invalid("key", "This is too long to be a key."));
    }
    PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(wrong)
}

fn parse<'a>(der: &'a CertificateDer<'_>) -> Result<X509Certificate<'a>> {
    match X509Certificate::from_der(der) {
        Ok(([], certificate)) => Ok(certificate),
        _ => Err(not_a_certificate()),
    }
}

fn facts_of(der: &CertificateDer<'_>) -> Result<Facts> {
    let certificate = parse(der)?;
    let found = certificate.subject_alternative_name().map_err(|_| not_a_certificate())?;
    let mut names = Vec::new();
    let mut others = Vec::new();
    for name in found.iter().flat_map(|found| &found.value.general_names) {
        match name {
            GeneralName::DNSName(name) => {
                let name = name.to_lowercase();
                if !is_domain(name.strip_prefix("*.").unwrap_or(&name)) {
                    return Err(not_this_name(&name));
                }
                names.push(name);
            }
            GeneralName::RFC822Name(name) | GeneralName::URI(name) => others.push(*name),
            GeneralName::IPAddress(bytes) => {
                let ip = <[u8; 4]>::try_from(*bytes).map(IpAddr::from);
                let ip = ip.or_else(|_| <[u8; 16]>::try_from(*bytes).map(IpAddr::from));
                return Err(ip.map_or_else(|_| not_a_certificate(), |ip| not_this_name(&ip)));
            }
            GeneralName::Invalid(..) => return Err(not_a_certificate()),
            _ => {}
        }
    }
    for name in certificate.subject().iter_common_name() {
        others.push(name.as_str().map_err(|_| not_a_certificate())?);
    }
    names.sort();
    names.dedup();
    let mut facts = Facts { names, starts_at: 0, expires_at: 0, last_day: String::new() };
    // Caddy also uses it for these, so nobody may be surprised by one.
    for name in others {
        let name = name.trim().to_lowercase();
        if could_be_a_site(&name) && !facts.names.contains(&name) && !facts.covers(&name) {
            return Err(not_this_name(&name));
        }
    }
    if facts.names.is_empty() {
        return Err(Error::invalid("chain", "This certificate names no domain."));
    }
    let valid = certificate.validity();
    let end = valid.not_after.to_datetime();
    facts.starts_at = valid.not_before.timestamp() * 1000;
    facts.expires_at = valid.not_after.timestamp() * 1000;
    facts.last_day = end.date().to_string();
    Ok(facts)
}

fn is_domain(name: &str) -> bool {
    let letter = |letter: u8| letter.is_ascii_alphanumeric() || matches!(letter, b'-' | b'_');
    name.split('.').all(|part| !part.is_empty() && part.bytes().all(letter))
}

/// Not such as "My Company", an email address or the address of a page.
fn could_be_a_site(name: &str) -> bool {
    let letter = |letter: u8| letter.is_ascii_alphanumeric() || b"-_.*".contains(&letter);
    name.contains(['.', '*']) && name.bytes().all(letter)
}

fn not_this_name(name: &impl Display) -> Error {
    let message = format!(
        "This certificate is also for \"{name:.100}\". Podnest only takes certificates whose names \
         are all listed as domains, such as shop.com or *.shop.com."
    );
    Error::invalid("chain", message)
}

fn not_a_certificate() -> Error {
    Error::invalid(
        "chain",
        "This is not a certificate that Podnest can read. It starts with -----BEGIN CERTIFICATE.",
    )
}

fn pem(label: &str, der: &[u8]) -> String {
    use base64::{Engine, prelude::BASE64_STANDARD};

    let text = BASE64_STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in text.as_bytes().chunks(64) {
        out.extend(line.iter().map(|&letter| char::from(letter)));
        out.push('\n');
    }
    out + &format!("-----END {label}-----\n")
}
