//! Which address leads where, and the Caddy that carries it out.

mod caddy;
mod config;
mod handover;
mod proxies;
mod targets;

use std::{collections::BTreeMap, net::Ipv4Addr};

pub use caddy::Caddy;
pub(crate) use config::{HERE, PLAIN, literal, name_of, not_in_a_cdn, static_page};
use podnest_actions::areas::site_rules::{Rules, certificates::Facts};
use podnest_core::Secret;
pub(crate) use targets::ASLEEP;

use crate::spread::Way;
pub use targets::Life;

/// One address and what visitors get there.
#[derive(Clone, Debug)]
pub struct Site {
    /// A name such as `shop.com`, or `*.apps.example.com` for every name one level below.
    /// An exact name wins over a `*`.
    pub host: String,
    /// Only this part of the site, such as `/blog` with everything below it. The rest is empty.
    pub path: Option<String>,
    pub to: SiteTarget,
    /// Only for an app: the paths that other containers in its network answer.
    pub below: Vec<Below>,
    /// Set if this is another app at `path` of a host that has a site of its own. Then it says
    /// whether the app does not see the path.
    pub part: Option<bool>,
    /// Added to every answer, replacing what the app sends under the same name.
    pub headers: BTreeMap<String, String>,
    /// The service whose login gate is in front of this address, whatever the target is. `web`
    /// decides who gets in, and nobody does while `web` does not answer.
    pub gate: Option<String>,
    /// The service whose request log is on, for a site that its visitors see.
    pub log: Option<String>,
    /// For an app that may sleep while nobody visits.
    pub sleep: Option<Sleep>,
    /// The rules of its service: who gets in, and own pages. Like the gate, every address of a
    /// service needs them. Their headers are already in `headers`.
    pub rules: Rules,
}

/// A part of a site that another container answers.
#[derive(Clone, Debug)]
pub struct Below {
    /// Such as `/api`, with everything below it.
    pub path: String,
    /// Whether the container does not see the path.
    pub strip: bool,
    pub container: String,
    pub port: u16,
    pub https: bool,
}

#[derive(Clone, Debug)]
pub struct Sleep {
    pub service_id: String,
    /// It sleeps now, so Caddy asks `web` to wake it up before it passes a request on.
    pub now: bool,
}

#[derive(Clone, Debug)]
pub enum SiteTarget {
    /// The environment is needed because Caddy is in the network of every environment, and only
    /// the name together with its network is sure to be the right container.
    App {
        environment_id: String,
        container: String,
        port: u16,
        /// It speaks only HTTPS there.
        https: bool,
    },
    Dashboard,
    /// A program that Podnest does not run, on another machine. Only `outside_sites` makes one,
    /// after it looked where the address leads.
    Outside {
        address: Ipv4Addr,
        port: u16,
        /// It speaks HTTPS. Its certificate is not checked.
        https: bool,
    },
    /// The single deploys, each at its own name below a `*`. `web` tells for each request which
    /// one it is, so that a new deploy changes nothing here.
    Deploys,
    /// Another host. The path and query are kept.
    Redirect(String),
    Page(StaticPage),
    /// The Caddy of a server behind this one, which has the site itself.
    Elsewhere(Box<Way>),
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

/// One that a person brought, or that Podnest got for the apps domain. Caddy uses it for every site whose name is in it.
#[derive(Clone, Debug)]
pub struct Certificate {
    pub id: String,
    /// As PEM, like the key.
    pub chain: String,
    pub key: Secret,
    pub facts: Facts,
}

/// Where the other certificates come from.
#[derive(Clone, Debug)]
pub enum Tls {
    /// Let's Encrypt. With an email address also ZeroSSL, if Let's Encrypt fails.
    Public { email: Option<String> },
    /// Caddy's own, which browsers do not trust. For tests and private networks.
    Internal,
    /// None here, because a Cloudflare Tunnel brings the visitors and Cloudflare holds the
    /// certificates. `from` is the tunnel's address in its network with Caddy. Only what comes
    /// from there is believed about a visitor, and everybody else is led to HTTPS, which means
    /// through the tunnel.
    Tunnel { from: Ipv4Addr },
    /// Plain HTTP only.
    Off,
}

/// Whom to believe about a visitor's address on some sites.
#[derive(Clone, Debug)]
struct Cloudflare {
    /// Its networks, such as `173.245.48.0/20`.
    from: Vec<String>,
    /// The names whose DNS leads to Cloudflare and nowhere else.
    hosts: Vec<String>,
}
