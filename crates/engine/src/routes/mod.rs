//! Which address leads where, and the Caddy that carries it out.

mod caddy;
mod config;
mod targets;

use std::collections::BTreeMap;

pub use caddy::Caddy;

/// One address and what visitors get there.
#[derive(Clone, Debug)]
pub struct Site {
    /// A name such as `shop.com`, or `*.apps.example.com` for every name one level below.
    /// An exact name wins over a `*`.
    pub host: String,
    pub to: SiteTarget,
    /// Added to every answer, replacing what the app sends under the same name.
    pub headers: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub enum SiteTarget {
    /// The environment is needed because Caddy is in the network of every environment, and only
    /// the name together with its network is sure to be the right container.
    App {
        environment_id: String,
        container: String,
        port: u16,
    },
    Dashboard,
    /// Another host. The path and query are kept.
    Redirect(String),
    Page(StaticPage),
}

/// A small page that Caddy shows by itself, such as "waking up" or "expired". Plain text only.
#[derive(Clone, Debug)]
pub struct StaticPage {
    pub status: u16,
    pub title: String,
    pub message: String,
    /// Loads the page again after this many seconds.
    pub refresh_seconds: Option<u32>,
}

/// Where certificates come from.
#[derive(Clone, Debug)]
pub enum Tls {
    /// Let's Encrypt. With an email address also ZeroSSL, if Let's Encrypt fails.
    Public { email: Option<String> },
    /// Caddy's own, which browsers do not trust. For tests and private networks.
    Internal,
    /// Plain HTTP only.
    Off,
}
