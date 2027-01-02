use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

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
    /// Such as `deploy.example.com`.
    pub dashboard_domain: Option<String>,
    /// Such as `apps.example.com`. Every app gets an address below it.
    pub apps_domain: Option<String>,
    /// Certificates from Caddy itself instead of a public authority, for tests and private networks.
    pub tls_internal: bool,
    /// Off in API-only mode: then `web` sends no pages, only the API.
    pub dashboard: bool,
    /// Switches on ZeroSSL for when Let's Encrypt fails. Both get this address.
    pub certificate_email: Option<String>,
    /// The web servers or the CDN in front of this server, such as `203.0.113.0/24`. Only these are
    /// believed about a visitor's address, and about HTTPS on port 80.
    pub proxies: Vec<String>,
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
            dashboard_domain: var("PODNEST_DASHBOARD_DOMAIN"),
            apps_domain: var("PODNEST_APPS_DOMAIN"),
            tls_internal: match or("PODNEST_TLS", "public").as_str() {
                "public" => false,
                "internal" => true,
                _ => {
                    return Err(Error::invalid(
                        "PODNEST_TLS",
                        "PODNEST_TLS must be public or internal.",
                    ));
                }
            },
            dashboard: match or("PODNEST_DASHBOARD", "on").as_str() {
                "on" => true,
                "off" => false,
                _ => {
                    return Err(Error::invalid(
                        "PODNEST_DASHBOARD",
                        "PODNEST_DASHBOARD must be on or off.",
                    ));
                }
            },
            certificate_email: var("PODNEST_CERTIFICATE_EMAIL").map(check_email).transpose()?,
            proxies: check_proxies(&or("PODNEST_PROXIES", ""))?,
            data_dir,
        })
    }

    /// The one-time code in the setup link. The installer writes it, and setup deletes it.
    pub fn setup_token_file(&self) -> PathBuf {
        self.data_dir.join("setup-token")
    }

    /// Where the key for `SecretBox` is kept.
    pub fn key_file(&self) -> PathBuf {
        self.data_dir.join("secret.key")
    }
}

fn check_email(email: String) -> Result<String> {
    let is_plain = |c: char| c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '<' | '>' | ',');
    match email.split_once('@') {
        Some((name, host))
            if !name.is_empty()
                && host.contains('.')
                && !host.contains('@')
                && email.chars().all(is_plain) =>
        {
            Ok(email)
        }
        _ => Err(Error::invalid(
            "PODNEST_CERTIFICATE_EMAIL",
            "PODNEST_CERTIFICATE_EMAIL must be one email address, such as you@example.com.",
        )),
    }
}

/// Addresses and ranges, with a comma or a space between them.
fn check_proxies(list: &str) -> Result<Vec<String>> {
    let all = list.split([',', ' ']).filter(|one| !one.is_empty());
    all.map(|one| {
        let (ip, size) = one.split_once('/').map_or((one, None), |(ip, size)| (ip, Some(size)));
        // Wider than any company's range. Whoever is in it can say that they are somebody else.
        let fits = |ip: IpAddr, size: &str| {
            let sizes = if ip.is_ipv4() { 8..=32 } else { 16..=128 };
            size.parse().is_ok_and(|size: u8| sizes.contains(&size))
        };
        match ip.parse() {
            Ok(ip) if size.is_none_or(|size| fits(ip, size)) => Ok(one.to_owned()),
            _ => Err(Error::invalid(
                "PODNEST_PROXIES",
                format!(
                    "PODNEST_PROXIES must be a list of addresses or ranges, such as 203.0.113.7 or \
                     203.0.113.0/24, and no range may be wider than /8, or /16 for IPv6. \
                     \"{one}\" is not one."
                ),
            )),
        }
    })
    .collect()
}

/// The documented defaults. Tests change what they need, so that a new setting breaks none of them.
impl Default for Config {
    fn default() -> Self {
        Self::from_vars(|_| None).expect("the defaults are valid")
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
            .field("dashboard_domain", &self.dashboard_domain)
            .field("apps_domain", &self.apps_domain)
            .field("tls_internal", &self.tls_internal)
            .field("dashboard", &self.dashboard)
            .field("certificate_email", &self.certificate_email)
            .field("proxies", &self.proxies)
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
    fn a_wrong_kind_of_certificate_is_refused() {
        let tls = |kind: &'static str| {
            Config::from_vars(move |name| (name == "PODNEST_TLS").then(|| kind.into()))
        };
        assert!(tls("internal").unwrap().tls_internal);
        assert!(!tls("public").unwrap().tls_internal);
        assert!(tls("none").is_err());
    }

    #[test]
    fn the_dashboard_can_be_left_out() {
        let dashboard = |kind: &'static str| {
            Config::from_vars(move |name| (name == "PODNEST_DASHBOARD").then(|| kind.into()))
        };
        assert!(Config::default().dashboard);
        assert!(dashboard("on").unwrap().dashboard);
        assert!(!dashboard("off").unwrap().dashboard);
        assert!(dashboard("no").unwrap_err().public_message().contains("PODNEST_DASHBOARD"));
    }

    #[test]
    fn the_email_for_certificates_is_optional_and_checked() {
        let email = |text: &'static str| {
            Config::from_vars(move |name| {
                (name == "PODNEST_CERTIFICATE_EMAIL").then(|| text.to_owned())
            })
        };
        assert_eq!(Config::default().certificate_email, None);
        assert_eq!(email("a@b.test").unwrap().certificate_email.as_deref(), Some("a@b.test"));
        for wrong in ["a", "a@b", "@b.test", "a@b.test, c@d.test", "a b@c.test", "a@b@c.test"] {
            let error = email(wrong).unwrap_err().public_message();
            assert!(error.contains("PODNEST_CERTIFICATE_EMAIL"), "{wrong}: {error}");
        }
    }

    #[test]
    fn only_a_list_of_addresses_can_be_proxies() {
        let proxies = |text: &'static str| {
            Config::from_vars(move |name| (name == "PODNEST_PROXIES").then(|| text.to_owned()))
        };
        assert!(Config::default().proxies.is_empty());
        let some = proxies("203.0.113.7, 198.51.100.0/24 2001:db8::/32").unwrap().proxies;
        assert_eq!(some, ["203.0.113.7", "198.51.100.0/24", "2001:db8::/32"]);
        let wrong =
            ["proxy.test", "0.0.0.0/0", "::/0", "1.2.3.4/33", "1.2.3.4/", "1.2.3.4/7", "/8"];
        for wrong in wrong {
            let error = proxies(wrong).unwrap_err().public_message();
            assert!(error.contains("PODNEST_PROXIES") && error.contains(wrong), "{error}");
        }
    }

    #[test]
    fn the_database_password_does_not_print() {
        let config = Config::from_vars(|name| {
            (name == "PODNEST_DATABASE_URL").then(|| "postgres://podnest:hunter2@db/podnest".into())
        });
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
