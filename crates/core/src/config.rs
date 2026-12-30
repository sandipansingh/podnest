use std::{fmt, net::SocketAddr, path::PathBuf};

use crate::{Error, Result};

/// The settings `podnest-server` needs before it can open its database.
#[derive(Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    /// May hold a password, so it is hidden when this is printed.
    pub database_url: String,
    pub web_addr: SocketAddr,
    pub engine_socket: PathBuf,
    pub caddy_socket: PathBuf,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_vars(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
    }

    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let or = |name: &str, default: &str| var(name).unwrap_or_else(|| default.to_owned());
        let data_dir = PathBuf::from(or("PODNEST_DATA_DIR", "/var/lib/podnest"));
        let web_addr = or("PODNEST_WEB_ADDR", "0.0.0.0:3000");
        Ok(Self {
            database_url: var("PODNEST_DATABASE_URL")
                .unwrap_or_else(|| format!("sqlite://{}/podnest.db", data_dir.display())),
            web_addr: web_addr.parse().map_err(|_| {
                Error::invalid(
                    "PODNEST_WEB_ADDR",
                    format!("PODNEST_WEB_ADDR must be an address and port, not \"{web_addr}\"."),
                )
            })?,
            engine_socket: or("PODNEST_ENGINE_SOCKET", "/run/podnest/engine.sock").into(),
            caddy_socket: or("PODNEST_CADDY_SOCKET", "/run/caddy/admin.sock").into(),
            data_dir,
        })
    }

    /// Where the key for `SecretBox` is kept.
    pub fn key_file(&self) -> PathBuf {
        self.data_dir.join("secret.key")
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("data_dir", &self.data_dir)
            .field("database_url", &"***")
            .field("web_addr", &self.web_addr)
            .field("engine_socket", &self.engine_socket)
            .field("caddy_socket", &self.caddy_socket)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let config = Config::from_vars(|_| None).unwrap();
        assert_eq!(config.data_dir, PathBuf::from("/var/lib/podnest"));
        assert_eq!(config.database_url, "sqlite:///var/lib/podnest/podnest.db");
        assert_eq!(config.web_addr, "0.0.0.0:3000".parse().unwrap());
        assert_eq!(config.engine_socket, PathBuf::from("/run/podnest/engine.sock"));
        assert_eq!(config.caddy_socket, PathBuf::from("/run/caddy/admin.sock"));
        assert_eq!(config.key_file(), PathBuf::from("/var/lib/podnest/secret.key"));
    }

    #[test]
    fn the_database_follows_the_data_folder() {
        let config =
            Config::from_vars(|name| (name == "PODNEST_DATA_DIR").then(|| "/srv/p".into()));
        assert_eq!(config.unwrap().database_url, "sqlite:///srv/p/podnest.db");
    }

    #[test]
    fn a_wrong_address_names_the_setting() {
        let result = Config::from_vars(|name| (name == "PODNEST_WEB_ADDR").then(|| "3000".into()));
        assert!(result.unwrap_err().public_message().contains("PODNEST_WEB_ADDR"));
    }

    #[test]
    fn the_database_password_does_not_print() {
        let config = Config::from_vars(|name| {
            (name == "PODNEST_DATABASE_URL").then(|| "postgres://podnest:hunter2@db/podnest".into())
        });
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
