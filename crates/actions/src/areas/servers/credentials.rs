use super::{
    cloud::Rented,
    new_key::{NextKey, OldKey},
};
use anyhow::{Context, anyhow};
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, secret::for_sealing};
use podnest_db::{entities::servers, values::Sealed};
use serde::{Deserialize, Serialize};
use ssh_key::{Fingerprint, HashAlg, LineEnding, PrivateKey, PublicKey, private::Ed25519Keypair};

/// What `servers.key_sealed` holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credentials {
    /// In OpenSSH's format, without a password.
    #[serde(with = "for_sealing")]
    pub private_key: Secret,
    /// The line for `.ssh/authorized_keys` on the server.
    pub public_key: String,
    /// The server's own key. Empty until the first connection, and from then on no other machine
    /// is accepted at its address.
    pub host_key: Option<String>,
    /// The fingerprint of the only key to accept while `host_key` is empty. A person confirmed it.
    #[serde(default)]
    pub confirmed: Option<String>,
    /// If Podnest ordered it from a cloud.
    #[serde(default)]
    pub rented: Option<Rented>,
    /// The key that takes the place of this one at the next check.
    #[serde(default)]
    pub next: Option<NextKey>,
    /// Keys from before that `engine` still has to take off the server.
    #[serde(default)]
    pub retired: Vec<OldKey>,
}

impl Credentials {
    pub fn generate() -> Result<Self> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|error| anyhow!("no random numbers: {error}"))?;
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&seed).into(), "podnest").internal()?;
        Self::new(&key)
    }

    pub fn from_private_key(key: &Secret) -> Result<Self> {
        let wrong = |message: &str| Error::invalid("private_key", message);
        let key = PrivateKey::from_openssh(key.expose().trim()).map_err(|_| {
            wrong(
                "This is not a private key in OpenSSH's format. It starts with \
                 -----BEGIN OPENSSH PRIVATE KEY-----",
            )
        })?;
        if key.is_encrypted() {
            return Err(wrong(
                "This key has a password. Podnest needs one without, because nobody can type it.",
            ));
        }
        Self::new(&key)
    }

    fn new(key: &PrivateKey) -> Result<Self> {
        let mut public = PublicKey::from(key);
        public.set_comment("podnest");
        Ok(Self {
            private_key: Secret::from(key.to_openssh(LineEnding::LF).internal()?.to_string()),
            public_key: public.to_openssh().internal()?,
            host_key: None,
            confirmed: None,
            rented: None,
            next: None,
            retired: Vec::new(),
        })
    }

    pub fn open(secrets: &SecretBox, server: &servers::Model) -> Result<Self> {
        let sealed = server.key_sealed.as_ref().context("this server has no key")?;
        let plain = secrets.open(sealed.as_str(), &place(&server.id))?;
        serde_json::from_slice(&plain).internal()
    }

    pub(super) fn seal(&self, secrets: &SecretBox, server_id: &str) -> Result<Sealed> {
        let plain = serde_json::to_vec(self).internal()?;
        Ok(secrets.seal(&plain, &place(server_id))?.into())
    }

    pub(super) fn forget_host(self) -> Self {
        Self { host_key: None, confirmed: None, ..self }
    }
}

fn place(server_id: &str) -> String {
    format!("servers:{server_id}")
}

/// Refuses what cannot be a fingerprint, so that a typing mistake shows at once.
pub(super) fn check_fingerprint(text: &str) -> Result<String> {
    let parsed: Result<Fingerprint, _> = text.trim().parse();
    match parsed {
        Ok(fingerprint @ Fingerprint::Sha256(_)) => Ok(fingerprint.to_string()),
        _ => Err(Error::invalid(
            "fingerprint",
            "This is not a fingerprint. It starts with SHA256: and has 43 more characters.",
        )),
    }
}

/// Such as `SHA256:…`, the way `ssh-keygen -l` shows it.
pub fn fingerprint(public_key: &str) -> Result<String> {
    let key = PublicKey::from_openssh(public_key)
        .map_err(|_| Error::invalid("host_key", "This is not a public SSH key."))?;
    Ok(key.fingerprint(HashAlg::Sha256).to_string())
}
