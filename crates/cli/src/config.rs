//! What is kept on this computer: the servers a person signed in to, and which app a folder is.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Write},
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The folder inside an app's folder. It is never uploaded or added to Git.
pub const FOLDER: &str = ".podnest";

/// Holds the key, so it has no `Debug`.
#[derive(Clone)]
pub struct Login {
    pub url: String,
    pub key: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Servers {
    current: Option<String>,
    keys: BTreeMap<String, String>,
}

fn file() -> Result<PathBuf> {
    let folder = match env::var_os("PODNEST_CONFIG_DIR") {
        Some(folder) => folder.into(),
        None => dirs::config_dir()
            .context("Your home folder was not found. Set PODNEST_CONFIG_DIR.")?
            .join("podnest"),
    };
    Ok(folder.join("servers.json"))
}

impl Servers {
    pub fn load() -> Result<Self> {
        Ok(read(&file()?)?.unwrap_or_default())
    }

    fn save(&self) -> Result<()> {
        write_private(&file()?, &serde_json::to_string_pretty(self)?)
    }

    pub fn add(&mut self, login: Login) -> Result<()> {
        self.current = Some(login.url.clone());
        self.keys.insert(login.url, login.key);
        self.save()
    }

    /// Works from now on with a server that was signed in to before.
    pub fn choose_current(&mut self, url: String) -> Result<()> {
        if !self.keys.contains_key(&url) {
            bail!("You are not signed in to {url}. Run podnest login {url}.");
        }
        self.current = Some(url);
        self.save()
    }

    /// Forgets this server, or the current one. Never moves on to another server by itself,
    /// because the next command would then change something in the wrong place.
    pub fn remove(&mut self, url: Option<&str>) -> Result<Option<String>> {
        let Some(url) = url.map(str::to_owned).or_else(|| self.current.clone()) else {
            return Ok(None);
        };
        let known = self.keys.remove(&url).is_some();
        if self.current.as_ref() == Some(&url) {
            self.current = None;
        }
        self.save()?;
        Ok(known.then_some(url))
    }

    /// The server of this folder, or the one that was signed in to last.
    ///
    /// `PODNEST_URL` and `PODNEST_API_KEY` win, for scripts.
    pub fn choose(&self, link: Option<&Link>) -> Result<Login> {
        if let (Ok(url), Ok(key)) = (env::var("PODNEST_URL"), env::var("PODNEST_API_KEY")) {
            let url = address(&url, env::var_os("PODNEST_ALLOW_HTTP").is_some())?;
            if let Some(link) = link.filter(|link| link.server != url) {
                bail!("This folder belongs to {}, but PODNEST_URL is {url}.", link.server);
            }
            return Ok(Login { url, key });
        }
        let url = link.map(|link| &link.server).or(self.current.as_ref());
        let url = url.with_context(|| match self.keys.keys().cloned().collect::<Vec<_>>() {
            none if none.is_empty() => {
                "You are not signed in. Run podnest login <address>.".to_owned()
            }
            known => format!("Choose a server with podnest use <address>: {}.", known.join(", ")),
        })?;
        let key = self.keys.get(url);
        let key = key
            .with_context(|| format!("You are not signed in to {url}. Run podnest login {url}."))?;
        Ok(Login { url: url.clone(), key: key.clone() })
    }
}

/// Turns what a person typed into `https://host`.
pub fn address(text: &str, allow_http: bool) -> Result<String> {
    let text = text.trim();
    let full = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = url::Url::parse(&full).ok().filter(|url| matches!(url.scheme(), "http" | "https"));
    let url = url.with_context(|| format!("{text} is not a web address."))?;
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let here = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if url.scheme() == "http" && !here && !allow_http {
        bail!(
            "Everyone on the way could read your API key at an http:// address. Use https://, or \
             add --allow-http (PODNEST_ALLOW_HTTP=1 in scripts) if you trust the network."
        );
    }
    Ok(url.origin().ascii_serialization())
}

/// Which app a folder is. Holds no secrets.
#[derive(Clone, Serialize, Deserialize)]
pub struct Link {
    pub server: String,
    pub service_id: String,
    /// `podnest dev` may open the production database without asking again.
    #[serde(default)]
    pub production_is_fine: bool,
}

impl Link {
    /// Looks in this folder and the ones above it. Gives back the app's folder too.
    pub fn find(start: &Path) -> Result<Option<(PathBuf, Self)>> {
        for folder in start.ancestors() {
            if let Some(link) = read(&folder.join(FOLDER).join("link.json"))? {
                return Ok(Some((folder.to_owned(), link)));
            }
        }
        Ok(None)
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        write_private(&own_folder(folder)?.join("link.json"), &serde_json::to_string_pretty(self)?)
    }
}

/// Env vars that only `podnest dev` uses, with the secrets that the server never gives out.
pub fn dev_env(folder: &Path) -> PathBuf {
    folder.join(FOLDER).join("dev.env")
}

/// `.podnest`, which hides itself from Git.
pub fn own_folder(folder: &Path) -> Result<PathBuf> {
    let own = folder.join(FOLDER);
    fs::create_dir_all(&own).with_context(|| format!("{} could not be made", own.display()))?;
    let ignore = own.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "*\n")?;
    }
    Ok(own)
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let value = serde_json::from_str(&text);
            Ok(Some(value.with_context(|| format!("{} is damaged", path.display()))?))
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("{} could not be read", path.display())),
    }
}

/// Writes a file that only this person can read. It is never half written.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    let write = || {
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        // On Unix, a temporary file is private from the start.
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(text.as_bytes())?;
        file.persist(path)?;
        anyhow::Ok(())
    };
    write().with_context(|| format!("{} could not be saved", path.display()))
}
