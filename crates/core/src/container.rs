use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::Secret;

/// Everything needed to start one container.
#[derive(Clone, Debug, Default)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    pub env: BTreeMap<String, Secret>,
    /// Empty means the image's own. Give `command` too, because Docker then ignores the image's.
    pub entrypoint: Option<Vec<String>>,
    /// Empty means the image's own command.
    pub command: Option<Vec<String>>,
    /// Decides the network. Containers of different environments cannot reach each other.
    pub environment_id: String,
    /// Gives it no network at all, so that it reaches nothing and nothing reaches it, not even in
    /// its own environment. It must have no `aliases` and no `ports`.
    pub offline: bool,
    /// Puts it in the server's own network instead of one of Docker's, where it reaches everything that
    /// the server reaches. Set it only after checking that the person who chose it has the permission
    /// `servers.host_network`. It must have no `aliases`, no `ports` and no links. The value is the ID
    /// of the app that has it, so that all its containers there can be found.
    pub host_network: Option<String>,
    /// Extra names it answers to inside its environment's network.
    pub aliases: Vec<String>,
    pub mounts: Vec<Mount>,
    /// Whether `mounts` may hold folders of the server. Set it only after checking that the person
    /// who chose them has the permission `servers.mount`, which gives control of the server and is
    /// for the Owner alone. Named volumes do not need it.
    pub server_folders: bool,
    /// Ports that lead from the server to it, usually also from outside. Apps do not need any,
    /// because their visitors come through Caddy.
    pub ports: Vec<Port>,
    pub memory_mb: u64,
    /// Thousandths of a CPU core. Empty means no limit.
    pub cpu_milli: Option<u64>,
    pub labels: BTreeMap<String, String>,
    /// Whether Docker starts it again after a crash or a reboot.
    pub restart: bool,
    /// What only Compose projects ask for.
    pub extras: Extras,
}

/// Settings of a container that most have no use for. None of them gives a right over the server,
/// and `Host::start` checks that again.
#[derive(Clone, Debug, Default, Hash)]
pub struct Extras {
    /// Names that only this container uses for others in its network: `(container, name)`. They
    /// win over the names everybody sees, so that two projects can both have a `db`. The other
    /// container may be made later.
    pub links: Vec<(String, String)>,
    /// Files and folders inside a volume.
    pub parts: Vec<VolumePart>,
    /// Volumes of `mounts` whose files belong to one user and group. They get them before the
    /// container starts.
    pub owners: VolumeOwners,
    pub health: Option<HealthTest>,
    /// Folders in memory, with Docker's options.
    pub tmpfs: BTreeMap<String, String>,
    pub user: Option<String>,
    pub working_dir: Option<String>,
    pub hostname: Option<String>,
    pub shm_bytes: Option<u64>,
    /// Name, soft and hard limit.
    pub ulimits: Vec<(String, i64, i64)>,
    /// Only `net.…`, which counts in the container's own network.
    pub sysctls: BTreeMap<String, String>,
    /// Lines such as `name:address` for its own `/etc/hosts`.
    pub hosts: Vec<String>,
    /// Rights to take away, and which of the usual ones to keep of them.
    pub drop_rights: Vec<String>,
    pub keep_rights: Vec<String>,
    pub init: bool,
    pub tty: bool,
    pub stdin: bool,
    /// Its own disk cannot be written.
    pub read_only: bool,
    pub stop_signal: Option<String>,
    pub stop_seconds: Option<u32>,
    /// With `restart`: not after it ended well.
    pub only_after_failure: bool,
    /// The IDs of NVIDIA cards that it may use, such as `GPU-18a3e86f-…`. Set them only for an app
    /// of the server's own team, because a card gives code a way to the server's kernel.
    pub gpus: Vec<String>,
}

/// A file or folder of a volume, which must be there already.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VolumePart {
    pub volume: String,
    pub path: String,
    pub target: String,
    pub read_only: bool,
}

/// Adds nothing to a hash while it is empty. Otherwise an update of Podnest would restart every
/// Compose project, because `engine` keeps the hash of what a container was made from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeOwners(pub Vec<VolumeOwner>);

impl Hash for VolumeOwners {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.iter().for_each(|owner| owner.hash(state));
    }
}

/// Who owns all files of a volume.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VolumeOwner {
    pub volume: String,
    pub user: u32,
    pub group: u32,
}

/// How Docker finds out whether an app works.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HealthTest {
    /// Empty keeps the test of the image, and `["NONE"]` switches it off.
    pub test: Vec<String>,
    pub interval_ms: u64,
    pub timeout_ms: u64,
    pub start_ms: u64,
    pub retries: u32,
}

/// A command for inside a container.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerCommand {
    /// The program and its arguments. Never put a secret here: everyone on the server can read the
    /// arguments of a running program, and Docker writes them to its events.
    pub args: Vec<String>,
    /// Here is the place for secrets.
    pub env: BTreeMap<String, Secret>,
    /// The user inside the container. Empty means that of the container.
    pub user: Option<String>,
}

impl ContainerCommand {
    pub fn new<T: Into<String>>(args: impl IntoIterator<Item = T>) -> Self {
        Self { args: args.into_iter().map(Into::into).collect(), env: BTreeMap::new(), user: None }
    }

    pub fn user(mut self, user: Option<String>) -> Self {
        self.user = user;
        self
    }

    pub fn env(mut self, name: &str, value: impl Into<Secret>) -> Self {
        self.env.insert(name.to_owned(), value.into());
        self
    }
}

/// A port of a container that is opened on the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Port {
    pub container: u16,
    pub server: u16,
    /// Otherwise it is TCP.
    pub udp: bool,
    /// Only the server itself can reach it. Otherwise it is open on all addresses of the server.
    pub local_only: bool,
    /// Open only on this address of the server. Not together with `local_only`.
    pub address: Option<IpAddr>,
}

/// An address as it stands in front of a port.
pub fn before_port(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => format!("{address}:"),
        IpAddr::V6(address) => format!("[{address}]:"),
    }
}

/// A volume or folder that a container can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    /// A volume name, or a folder on the server if it starts with `/`.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

/// Folders of the server that lead to control of it, or to the data of other apps.
const PRIVATE: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/opt/podnest",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/lib/containerd",
    "/var/lib/docker",
    "/var/lib/podnest",
    "/var/spool/cron",
];

/// Whether no app may have this folder of the server. `more` are private too.
pub fn is_private_folder(source: &str, more: &[PathBuf]) -> bool {
    let Some(folder) = plain_path(source) else { return true };
    let private = PRIVATE.iter().map(PathBuf::from).chain(more.iter().cloned());
    // A folder around a private one shows it too.
    private
        .filter_map(|path| plain_path(path.to_str()?))
        .any(|private| folder.starts_with(&private) || private.starts_with(&folder))
}

/// The path without `.` and double slashes, or `None` if it goes upwards. The usual links are
/// followed by hand, because the server's folders cannot be seen from inside engine's container.
fn plain_path(path: &str) -> Option<PathBuf> {
    let mut plain = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => return None,
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    match plain.strip_prefix("/var/run") {
        Ok(rest) => Some(Path::new("/run").join(rest)),
        Err(_) => Some(plain),
    }
}

/// One line of a build log or an app log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LogLine {
    pub at_ms: i64,
    /// Where it comes from, such as a container's name or a build step.
    pub source: String,
    pub stream: Stream,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Out,
    Err,
    /// Written by Podnest itself, not by the app.
    Podnest,
}

#[cfg(test)]
mod tests {
    use std::hash::DefaultHasher;

    use super::*;

    #[test]
    fn a_container_does_not_print_its_values() {
        let spec = ContainerSpec {
            name: "my-shop".into(),
            env: BTreeMap::from([("KEY".into(), Secret::from("hunter2"))]),
            ..Default::default()
        };
        let text = format!("{spec:?}");
        assert!(text.contains("KEY") && !text.contains("hunter2"));
    }

    #[test]
    fn a_volume_without_an_owner_changes_no_hash() {
        let hash = |value: &dyn Fn(&mut DefaultHasher)| {
            let mut hasher = DefaultHasher::new();
            value(&mut hasher);
            hasher.finish()
        };
        let owner = VolumeOwner { volume: "vol".into(), user: 1, group: 2 };
        assert_eq!(hash(&|to| VolumeOwners::default().hash(to)), hash(&|_| ()));
        assert_ne!(hash(&|to| VolumeOwners(vec![owner.clone()]).hash(to)), hash(&|_| ()));
    }

    #[test]
    fn a_log_line_has_one_json_shape() {
        let line = LogLine {
            at_ms: 5,
            source: "build".into(),
            stream: Stream::Podnest,
            text: "Starting".into(),
        };
        let json = serde_json::to_value(&line).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "at_ms": 5, "source": "build", "stream": "podnest", "text": "Starting" })
        );
        assert_eq!(serde_json::from_value::<LogLine>(json).unwrap(), line);
    }
}
