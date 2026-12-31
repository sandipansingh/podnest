use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

use aes_gcm::{
    Aes256Gcm,
    aead::{Generate, Key, KeyInit},
};
use anyhow::{Context, anyhow, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};

use super::SecretBox;
use crate::{Result, new_id};

impl SecretBox {
    /// Reads the key, or makes one on the first start. `web` and `engine` may do this at once.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        let cipher = Self::load(path)
            .and_then(|found| match found {
                Some(cipher) => Ok(cipher),
                None => {
                    create_key(path)?;
                    Self::load(path)?.context("the new key file is gone")
                }
            })
            .with_context(|| format!("encryption key {}", path.display()))?;
        Ok(Self(cipher))
    }

    fn load(path: &Path) -> anyhow::Result<Option<Aes256Gcm>> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let key = BASE64_STANDARD.decode(text.trim()).map_err(|_| anyhow!("it is damaged"))?;
        ensure!(key.len() == 32, "it is damaged");
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, Permissions::from_mode(0o600))?;
        }
        Ok(Some(Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("it is damaged"))?))
    }
}

/// Writes the key under a temporary name first, so that nobody ever reads half a key.
fn create_key(path: &Path) -> anyhow::Result<()> {
    let folder = path.parent().context("it needs a folder")?;
    fs::create_dir_all(folder)?;
    let draft = folder.join(new_id(".key"));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&draft)?;
        let key = Key::<Aes256Gcm>::generate();
        writeln!(file, "{}", BASE64_STANDARD.encode(key))?;
        file.sync_all()?;
        // Unlike a rename, this fails when another program was faster. Its key is then used.
        match fs::hard_link(&draft, path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
            _ => File::open(folder)?.sync_all(),
        }
    })();
    fs::remove_file(&draft).ok();
    Ok(result?)
}
