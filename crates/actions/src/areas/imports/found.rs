//! What was found in another platform, in Podnest's words. Each importer turns what it reads into
//! this, and [`RunImport`](super::RunImport) creates it.
//!
//! Notes are for people: plain sentences about what is different or cannot come over. They are
//! saved in the audit log, so they must never hold a secret value.

use std::collections::BTreeMap;

use podnest_core::{Secret, secret::for_sealing};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::areas::{
    compose::Stack,
    crons::CronSpec,
    databases::Limits,
    services::{SourceSpec, maybe_sealed},
    site_rules::{Bots, Redirect},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Found {
    /// The platform, such as "Dokploy".
    pub from: String,
    /// The addresses are Podnest's own. They can be usual words such as `db`, so env vars get the
    /// new ones only where a value certainly names a host.
    #[serde(default)]
    pub from_podnest: bool,
    pub projects: Vec<FoundProject>,
    /// About things that belong to no project, such as servers and keys.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FoundProject {
    pub name: String,
    pub env: Vec<FoundVar>,
    pub environments: Vec<FoundEnvironment>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FoundEnvironment {
    pub name: String,
    /// The first one that says so becomes the project's production environment. If none does, it is
    /// the first of all.
    pub production: bool,
    pub env: Vec<FoundVar>,
    pub services: Vec<FoundService>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoundService {
    pub name: String,
    /// The host name under which other services reached it. Env vars that name it get the new one.
    pub old_address: Option<String>,
    pub what: What,
    pub env: Vec<FoundVar>,
    pub domains: Vec<FoundDomain>,
    pub mounts: Vec<FoundMount>,
    /// They come over switched off, so that nothing runs twice while the old one still goes on.
    #[serde(default)]
    pub crons: Vec<CronSpec>,
    /// Visitors had to sign in or give a password there. Then the login gate is on here.
    pub protected: bool,
    #[serde(default)]
    pub rules: FoundRules,
    pub notes: Vec<String>,
}

impl FoundService {
    pub fn new(name: impl Into<String>, what: What) -> Self {
        Self {
            name: name.into(),
            old_address: None,
            what,
            env: Vec::new(),
            domains: Vec::new(),
            mounts: Vec::new(),
            crons: Vec::new(),
            protected: false,
            rules: FoundRules::default(),
            notes: Vec::new(),
        }
    }
}

/// What an app had for its visitors, as in `site_rules`. If Podnest refuses it, the login gate is on
/// instead, so that nobody gets in who was kept out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundRules {
    pub pages: BTreeMap<String, String>,
    pub allow_ips: Vec<String>,
    pub block_ips: Vec<String>,
    pub headers: BTreeMap<String, String>,
    /// Plans from before it existed do not have it.
    #[serde(default)]
    pub redirects: Vec<Redirect>,
    #[serde(default)]
    pub compress: bool,
    #[serde(default)]
    pub bots: Bots,
    #[serde(default)]
    pub searchable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum What {
    App {
        source: Option<SourceSpec>,
        /// As in `AppSettings`, only what differs from the default.
        settings: BTreeMap<String, Value>,
        /// The text of a Dockerfile that was written in the other platform. It is then the source.
        #[serde(default, with = "maybe_sealed")]
        dockerfile: Option<Secret>,
        /// Whether a push deployed it. If not, automatic deploys are paused here too.
        auto_deploy: bool,
    },
    Database {
        engine: String,
        version: Option<String>,
        username: Option<String>,
        database_name: Option<String>,
        #[serde(with = "for_sealing")]
        password: Secret,
        limits: Limits,
    },
    Compose {
        /// Its `env` stays empty, because `FoundService::env` has them, and folders of the server
        /// are never allowed.
        stack: Stack,
        /// Instead of the file in `stack`, if it is in Git.
        source: Option<SourceSpec>,
        /// As for an app.
        auto_deploy: bool,
    },
    /// Something Podnest cannot create. It is only listed.
    LeftOut {
        /// Such as "app" or "database".
        kind: String,
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoundVar {
    pub name: String,
    #[serde(with = "for_sealing")]
    pub value: Secret,
    pub secret: bool,
    pub build_time: bool,
}

impl FoundVar {
    /// Secret and also there while building, as for a new env var.
    pub fn new(name: impl Into<String>, value: Secret) -> Self {
        Self { name: name.into(), value, secret: true, build_time: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoundDomain {
    pub host: String,
    pub path: String,
    pub port: Option<u16>,
    /// The part of a Compose stack that answers.
    pub service: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoundMount {
    /// Where it is inside the container.
    pub path: String,
    pub what: MountKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MountKind {
    Volume {
        name: String,
    },
    File {
        #[serde(with = "for_sealing")]
        content: Secret,
    },
    /// A folder of the old server.
    Folder {
        host_path: String,
    },
}

/// Whether labels for Traefik or Caddy keep strangers out, or may do so in a way that only the old
/// server knows. Podnest does not use such labels, so without this everyone could open the site.
pub fn asks_for_login(labels: &str) -> bool {
    let rules = ["basicauth", "basic_auth", "digestauth", "forwardauth", "forward_auth"];
    let networks = ["ipallowlist", "ipwhitelist", "remote_ip", "client_ip"];
    // Client certificates, and parts of a Caddyfile or labels that are somewhere else.
    let others = ["tls.options", "client_auth", "caddy.import", "authorize", "authenticate"];
    let all = labels.to_ascii_lowercase();
    let unknown = |name: &str| !all.contains(&format!("middlewares.{name}."));
    all.contains("label_file")
        || all.lines().any(|line| {
            let for_proxy = line.contains("traefik.") || line.contains("caddy");
            let mut words = rules.iter().chain(&networks).chain(&others);
            for_proxy && (words.any(|word| line.contains(word)) || used(line).any(unknown))
        })
}

/// The middlewares that a label such as `traefik.http.routers.shop.middlewares=login,gzip` uses.
/// Traefik also finds those of other stacks by such a name.
fn used(line: &str) -> impl Iterator<Item = &str> {
    // More than once in one line: a middleware can be a chain of others, and YAML can put all
    // labels in one line.
    let names = line.split(".middlewares").skip(1).filter_map(|rest| {
        // Without this it is the definition of one, such as `traefik.http.middlewares.gzip.compress`.
        rest.trim_start_matches(['"', '\'', ' ']).strip_prefix(['=', ':'])
    });
    let names = names.flat_map(|names| names.split(','));
    names.map(|name| name.trim_matches(['"', '\'', ' ', ']', '}'])).filter(|name| !name.is_empty())
}
