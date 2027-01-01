//! What `engine` found out about the safety of a server. `web` only reads it.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::Protocol;

/// One that an older Podnest saved in another form counts as missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SafetyReport)]
pub struct Report {
    /// When it was made, in milliseconds.
    pub at: i64,
    /// Such as "Ubuntu 24.04.3 LTS".
    pub system: String,
    /// Whether Podnest can change anything here. That needs systemd.
    pub can_change: bool,
    /// Whether it can look after the installed programs. That needs apt.
    pub can_update: bool,
    pub ssh: Ssh,
    pub open: Vec<OpenPort>,
    pub firewall: Firewall,
    pub guard: Guard,
    pub crowdsec: CrowdSec,
    pub updates: Updates,
    pub pending: Option<Pending>,
}

impl Report {
    /// Whether there is anything here that Podnest switched on, or a change that waits to be kept.
    pub fn is_protected(&self) -> bool {
        self.firewall.on
            || self.ssh.managed
            || self.guard.on
            || self.crowdsec.on
            || self.updates.automatic
            || self.pending.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SafetyOfSsh)]
pub struct Ssh {
    pub ports: Vec<u16>,
    /// Whether anybody may sign in with a password. Empty if it could not be found out.
    pub passwords: Option<bool>,
    /// As OpenSSH calls it, such as `yes`, `no` or `without-password`.
    pub root_login: Option<String>,
    /// Whether it was Podnest that switched passwords off.
    pub managed: bool,
    /// Keys that signed in as an administrator in the last 90 days and still may. Podnest's own
    /// key is not one of them.
    pub working_keys: Vec<WorkingKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = WorkingSshKey)]
pub struct WorkingKey {
    pub user: String,
    pub fingerprint: String,
}

/// A port on which something listens for others.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct OpenPort {
    pub port: u16,
    pub protocol: Protocol,
    /// The program, or the container if Docker opened it.
    pub by: String,
    /// Docker leads these past the firewall of the server.
    pub docker: bool,
    /// Whether the firewall that Podnest switched on closes it.
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct NamedPort {
    pub protocol: Protocol,
    pub port: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ServerFirewall)]
pub struct Firewall {
    pub on: bool,
    /// Open besides SSH, 80 and 443.
    pub ports: Vec<NamedPort>,
    /// Another one that already looks after this server, such as `ufw`.
    pub other: Option<String>,
}

/// Fail2ban.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Fail2ban)]
pub struct Guard {
    pub on: bool,
    /// Addresses that are blocked now.
    #[schema(value_type = Vec<String>)]
    pub blocked: Vec<IpAddr>,
}

/// CrowdSec looks for attacks in the log of SSH and blocks who makes them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = CrowdSec)]
pub struct CrowdSec {
    pub on: bool,
    /// Somebody else installed it, so Podnest leaves it alone.
    pub other: bool,
    /// Addresses that are blocked now.
    #[schema(value_type = Vec<String>)]
    pub blocked: Vec<IpAddr>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ServerUpdates)]
pub struct Updates {
    /// When the server last asked which versions there are. The list is as old as this.
    pub checked_at: Option<i64>,
    /// Whether `waiting` could be found out.
    pub known: bool,
    pub waiting: Vec<Update>,
    /// Whether security updates install themselves.
    pub automatic: bool,
    /// Some updates count only after a restart. Podnest never restarts a server by itself.
    pub restart_needed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ServerUpdate)]
pub struct Update {
    pub name: String,
    pub from: String,
    pub to: String,
    pub security: bool,
    /// A new version of Docker restarts every app.
    pub docker: bool,
}

/// A change that takes itself back unless it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = PendingSafetyChange)]
pub struct Pending {
    pub kind: PendingKind,
    pub since: i64,
    pub until: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PendingSafetyKind)]
pub enum PendingKind {
    Firewall,
    Passwords,
}
