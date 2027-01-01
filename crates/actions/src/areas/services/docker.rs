//! Docker options that an app may set. The list is short on purpose: none of them gives a right over
//! the server. `Host::start` checks most of it again.

use std::{collections::BTreeMap, net::IpAddr};

use podnest_core::{Error, Extras, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::areas::{compose::USUAL_RIGHTS, volumes::clean_path};

const MOST: usize = 20;
const LONGEST: usize = 255;
/// Some apps finish a long piece of work first. Only an old version gets all of this.
const LONGEST_STOP: u32 = 3600;
/// The most that one app may hold up a server that turns off.
const SERVER_OFF: u32 = 60;

/// Options for the app's container. They count for each new version from its deploy on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DockerOptions {
    /// The user that the app runs as, such as `1000` or `node:node`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// The size of `/dev/shm`. It counts as memory of the app. Docker's usual size is 64 MB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shm_mb: Option<u32>,
    /// Folders in memory, and how many MB each may hold. They are empty at each start.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tmpfs: BTreeMap<String, u32>,
    /// The app cannot write outside its volumes and the folders in memory.
    #[serde(skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// A small program that cleans up after processes that the app leaves behind.
    #[serde(skip_serializing_if = "is_false")]
    pub init: bool,
    /// Such as `SIGINT`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_signal: Option<String>,
    /// The time to end well, 10 seconds without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_seconds: Option<u32>,
    /// `nofile`, `nproc`, `core`, `memlock` or `stack`. -1 is no limit.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub ulimits: BTreeMap<String, Ulimit>,
    /// Only `net.…`, which counts in the app's own network.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sysctls: BTreeMap<String, String>,
    /// More names in `/etc/hosts`, and their IP addresses.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hosts: BTreeMap<String, String>,
    /// Takes all of Linux's special rights away, but those in `keep_rights`.
    #[serde(skip_serializing_if = "is_false")]
    pub drop_rights: bool,
    /// Such as `NET_BIND_SERVICE`. Only for `drop_rights`, and only what each container has anyway.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep_rights: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Ulimit {
    pub soft: i64,
    pub hard: i64,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn plain(text: &str, also: &str) -> bool {
    !text.is_empty()
        && text.len() <= LONGEST
        && text.chars().all(|c| c.is_ascii_alphanumeric() || also.contains(c))
}

/// A user inside a container, with or without a group.
pub(crate) fn check_user(user: &str) -> Result<()> {
    if plain(user, "_.-:") && !user.starts_with('-') {
        return Ok(());
    }
    Err(wrong("user", "It looks like 1000, node or 1000:1000."))
}

impl DockerOptions {
    pub(super) fn check(&self, memory_mb: u64) -> Result<()> {
        if let Some(user) = &self.user {
            check_user(user)?;
        }
        if self.working_dir.as_deref().is_some_and(|path| {
            !path.starts_with('/') || path.len() > LONGEST || path.chars().any(char::is_control)
        }) {
            return Err(wrong("working_dir", "Write the whole path in the app, such as /app."));
        }
        let fits = |mb: u32| mb > 0 && u64::from(mb) <= memory_mb;
        if self.shm_mb.is_some_and(|mb| !fits(mb)) {
            return Err(wrong("shm_mb", "It must be between 1 and the app's memory."));
        }
        for (path, mb) in &self.tmpfs {
            if clean_path(path).ok().as_ref() != Some(path) && path != "/run" {
                return Err(wrong("tmpfs", "Each needs a whole path in the app, such as /tmp."));
            }
            if !fits(*mb) {
                return Err(wrong("tmpfs", "A size must be between 1 and the app's memory."));
            }
        }
        if self.stop_signal.as_deref().is_some_and(|signal| {
            !signal.strip_prefix("SIG").is_some_and(|name| {
                !name.is_empty() && name.len() < 10 && name.chars().all(|c| c.is_ascii_uppercase())
            })
        }) {
            return Err(wrong("stop_signal", "It looks like SIGINT."));
        }
        if self.stop_seconds.is_some_and(|seconds| !(1..=LONGEST_STOP).contains(&seconds)) {
            return Err(wrong("stop_seconds", "It must be between 1 and 3600."));
        }
        for (name, limit) in &self.ulimits {
            if !["core", "memlock", "nofile", "nproc", "stack"].contains(&&**name) {
                return Err(wrong("ulimits", &format!("An app cannot change {name}.")));
            }
            let ordered = limit.hard == -1 || (limit.soft != -1 && limit.soft <= limit.hard);
            if limit.soft < -1 || limit.hard < -1 || !ordered {
                return Err(wrong("ulimits", "The soft limit cannot be above the hard one."));
            }
        }
        for (name, value) in &self.sysctls {
            if !name.starts_with("net.") || !plain(name, "._-") || !plain(value, "._- \t") {
                return Err(wrong("sysctls", "Only settings that start with net. are possible."));
            }
        }
        for (name, address) in &self.hosts {
            if !plain(name, ".-_") || address.parse::<IpAddr>().is_err() {
                return Err(wrong("hosts", "Each needs a name and an IP address."));
            }
        }
        if let Some(right) = self.keep_rights.iter().find(|r| !USUAL_RIGHTS.contains(&&***r)) {
            return Err(wrong("keep_rights", &format!("An app cannot have the right {right}.")));
        }
        let most = [self.tmpfs.len(), self.sysctls.len(), self.hosts.len(), self.keep_rights.len()];
        if most.iter().any(|count| *count > MOST) {
            return Err(wrong("docker", "It has more than 20 of one kind."));
        }
        Ok(())
    }

    /// What the container gets.
    pub fn extras(&self) -> Extras {
        Extras {
            user: self.user.clone(),
            working_dir: self.working_dir.clone(),
            shm_bytes: self.shm_mb.map(|mb| u64::from(mb) << 20),
            tmpfs: self
                .tmpfs
                .iter()
                .map(|(path, mb)| (path.clone(), format!("size={mb}m")))
                .collect(),
            read_only: self.read_only,
            init: self.init,
            stop_signal: self.stop_signal.clone(),
            // Docker waits for it when the server turns off. The engine gives an old version its
            // whole time by itself.
            stop_seconds: self.stop_seconds.map(|seconds| seconds.min(SERVER_OFF)),
            ulimits: self.ulimits.iter().map(|(name, l)| (name.clone(), l.soft, l.hard)).collect(),
            sysctls: self.sysctls.clone(),
            hosts: self.hosts.iter().map(|(name, address)| format!("{name}:{address}")).collect(),
            drop_rights: self.drop_rights.then(|| "ALL".to_owned()).into_iter().collect(),
            keep_rights: if self.drop_rights { self.keep_rights.clone() } else { Vec::new() },
            ..Extras::default()
        }
    }
}

fn wrong(name: &str, why: &str) -> Error {
    Error::invalid(name, format!("The Docker option {name} cannot be used. {why}"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::areas::services::AppSettings;

    fn read(docker: Value) -> podnest_core::Result<AppSettings> {
        AppSettings::read(&json!({ "docker": docker }))
    }

    #[test]
    fn harmless_options_are_taken() {
        let all = json!({
            "user": "1000:node", "working_dir": "/app", "shm_mb": 128, "tmpfs": { "/tmp": 64 },
            "read_only": true, "init": true, "stop_signal": "SIGINT", "stop_seconds": 60,
            "ulimits": { "nofile": { "soft": 1024, "hard": -1 } },
            "sysctls": { "net.core.somaxconn": "1024" }, "hosts": { "old.example.com": "10.1.2.3" },
            "drop_rights": true, "keep_rights": ["NET_BIND_SERVICE"],
        });
        let read = read(all.clone()).unwrap();
        assert_eq!(json!(read)["docker"], all);
        let extras = read.docker.extras();
        assert_eq!(extras.drop_rights, ["ALL"]);
        assert_eq!(extras.tmpfs["/tmp"], "size=64m");
        // Without them, nothing is saved.
        assert_eq!(json!(AppSettings::default()).get("docker"), None);
    }

    #[test]
    fn a_long_end_never_holds_up_a_server_that_turns_off() {
        for (wanted, docker) in [(30, 30), (60, 60), (3600, 60)] {
            let read = read(json!({ "stop_seconds": wanted })).unwrap();
            assert_eq!(read.docker.stop_seconds, Some(wanted));
            assert_eq!(read.docker.extras().stop_seconds, Some(docker));
        }
    }

    #[test]
    fn nothing_gives_a_right_over_the_server() {
        for wrong in [
            json!({ "privileged": true }),
            json!({ "network_mode": "host" }),
            json!({ "pid": "host" }),
            json!({ "devices": ["/dev/sda"] }),
            json!({ "cap_add": ["SYS_ADMIN"] }),
            json!({ "keep_rights": ["SYS_ADMIN"] }),
            json!({ "keep_rights": ["NET_RAW"] }),
            json!({ "security_opt": ["seccomp=unconfined"] }),
            json!({ "sysctls": { "kernel.core_pattern": "|/x" } }),
            json!({ "sysctls": { "net.core.somaxconn": "1\nkernel.x=1" } }),
            json!({ "ulimits": { "rtprio": { "soft": 1, "hard": 1 } } }),
            json!({ "ulimits": { "nofile": { "soft": 9, "hard": 1 } } }),
            json!({ "hosts": { "db": "host-gateway" } }),
            json!({ "hosts": { "a b": "10.0.0.1" } }),
            json!({ "user": "" }),
            json!({ "user": "-u" }),
            json!({ "working_dir": "app" }),
            json!({ "shm_mb": 513 }),
            json!({ "tmpfs": { "/tmp": 513 } }),
            json!({ "tmpfs": { "/proc": 1 } }),
            json!({ "stop_signal": "9" }),
            json!({ "stop_seconds": 3601 }),
        ] {
            assert!(read(wrong.clone()).is_err(), "{wrong}");
        }
    }
}
