//! Reads a Compose file, and refuses what would give a project control over the server.
//!
//! Every key is either understood, known to be harmless to leave out, or refused. A key nobody
//! thought of is refused too, so a new one in Docker Compose can never open a hole here.

use std::{
    cell::{Cell, LazyCell, RefCell},
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use podnest_core::{Error, Result, Secret};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{
    fill::{add_missing, fill},
    stack::Web,
};

pub const MOST_BYTES: usize = 1024 * 1024;
/// All values together that are filled in, counted each time.
pub const MOST_FILLED_IN: usize = 4 * 1024 * 1024;
const MOST_SERVICES: usize = 100;
/// Of one service, on Docker Swarm.
const MOST_COPIES: u32 = 100;
/// Without Docker Swarm they are all on one server.
const MOST_COPIES_HERE: u32 = 10;
const LONGEST_MESSAGE: usize = 1000;

/// The env var with the profiles that start.
pub(in crate::areas) const PROFILES: &str = "COMPOSE_PROFILES";

/// Rights every container has anyway, so asking for them changes nothing.
pub(in crate::areas) const USUAL_RIGHTS: &[&str] = &[
    "AUDIT_WRITE",
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "NET_BIND_SERVICE",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];

/// Limits an app may set for itself. Others, such as `rtprio`, take from the whole server.
/// `host::check` has the same list.
const ULIMITS: &[&str] = &["core", "memlock", "nofile", "nproc", "stack"];
/// 4 TB. More overflows on the way to Docker.
const MOST_MEMORY: u64 = 1 << 42;

/// Folders of the server that may be read without a permission. `host::check` has the same list.
const HARMLESS: &[&str] = &["/etc/localtime", "/etc/timezone"];

/// Ports of databases, which are never the website.
const DATABASES: &[u16] = &[
    1433, 3306, 5432, 5672, 6379, 6380, 7687, 8123, 9000, 9042, 9200, 9300, 11211, 26257, 27017,
    33060,
];

/// Left out with a word about it, because Podnest decides these or they make no difference.
const LEFT_OUT: &[&str] = &[
    "annotations",
    "attach",
    "blkio_config",
    "cpu_count",
    "cpu_percent",
    "cpu_period",
    "cpu_quota",
    "cpu_rt_period",
    "cpu_rt_runtime",
    "cpu_shares",
    "cpuset",
    "develop",
    "dns",
    "dns_opt",
    "dns_search",
    "domainname",
    "group_add",
    "isolation",
    "label_file",
    "labels",
    "logging",
    "mac_address",
    "mem_reservation",
    "mem_swappiness",
    "memswap_limit",
    "oom_kill_disable",
    "oom_score_adj",
    "pids_limit",
    "platform",
    "pull_policy",
    "scale",
    "storage_opt",
];

/// A whole Compose file with all variables filled in.
#[derive(Debug, Default)]
pub struct Project {
    pub services: BTreeMap<String, Service>,
    /// The named volumes that are used.
    pub volumes: BTreeSet<String>,
    /// Files whose content is in the Compose file or in a variable, by a path in the project.
    pub files: BTreeMap<String, Secret>,
    /// What was left out, in words for a person.
    pub notes: Vec<String>,
    /// The variables that have no value, and are empty now.
    pub missing: BTreeSet<String>,
    /// The volumes without a name: the service and the folder each is for.
    unnamed: BTreeMap<String, (String, String)>,
    /// Volumes without a name whose usual name was taken, with that name.
    once_shared: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Service {
    /// `deploy.update_config.order`: two of it must never run at the same time.
    pub stop_first: bool,
    pub image: Option<String>,
    pub build: Option<Build>,
    pub entrypoint: Option<Vec<String>>,
    pub command: Option<Vec<String>>,
    pub env: BTreeMap<String, Secret>,
    pub env_files: Vec<EnvFile>,
    pub mounts: Vec<ServiceMount>,
    /// Folders kept in memory, with Docker's options.
    pub tmpfs: BTreeMap<String, String>,
    pub ports: Vec<PublishedPort>,
    pub expose: Vec<u16>,
    pub after: BTreeMap<String, After>,
    /// Those in `after` that may be missing.
    optional: BTreeSet<String>,
    pub health: Option<Health>,
    /// Other names of this service inside the project.
    pub names: Vec<String>,
    /// Names this service alone uses for others: `(service, name)`.
    pub links: Vec<(String, String)>,
    pub restart: Restart,
    /// The file says so itself.
    pub names_restart: bool,
    /// How many containers the file asks for. Only Docker Swarm runs more than one.
    pub copies: Option<u32>,
    pub memory_mb: Option<u64>,
    pub cpu_milli: Option<u64>,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub working_dir: Option<String>,
    pub shm_bytes: Option<u64>,
    /// Name, soft and hard limit.
    pub ulimits: Vec<(String, i64, i64)>,
    pub sysctls: BTreeMap<String, String>,
    pub hosts: Vec<String>,
    pub drop_rights: Vec<String>,
    /// Only `USUAL_RIGHTS`.
    pub add_rights: Vec<String>,
    pub init: bool,
    pub tty: bool,
    pub stdin: bool,
    pub read_only: bool,
    pub stop_signal: Option<String>,
    pub stop_seconds: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Build {
    /// Inside the project. Empty is the project's own folder.
    pub context: String,
    pub dockerfile: Dockerfile,
    pub args: BTreeMap<String, String>,
    /// The stage to stop at, or else the last one.
    pub target: Option<String>,
    /// What the file passes on by name. Only the steps that ask for one see it.
    pub secrets: BTreeMap<String, BuildSecret>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dockerfile {
    /// A path inside the context.
    Context(String),
    /// A path in the project, outside the context.
    Project(String),
    /// It is in the Compose file itself.
    Text(String),
}

#[derive(Clone, Debug)]
pub enum BuildSecret {
    Text(Secret),
    /// A file of the project.
    Path(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvFile {
    pub path: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceMount {
    pub from: From,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum From {
    /// A volume, by its name in the file.
    Volume(String),
    /// A file or folder of the project, such as `files/nginx.conf`.
    Project(String),
    /// A folder of the server.
    Server(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishedPort {
    pub container: u16,
    pub server: Option<u16>,
    pub udp: bool,
    pub open_to: OpenTo,
}

impl PublishedPort {
    /// The port of the server that it opens if the project may open ports. Websites have the UDP
    /// ports of theirs already.
    pub fn opens(&self) -> Option<u16> {
        self.server.filter(|port| !(self.udp && [80, 443].contains(port)))
    }
}

/// Who can reach a port, from the address of the server in front of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTo {
    Everyone,
    /// Only the server itself, as with `127.0.0.1`.
    Server,
    /// One address of the server, which Podnest cannot do.
    Other,
}

impl OpenTo {
    /// An empty address counts as a wrong one: a file that names one, perhaps with an env var that
    /// is empty now, did not mean everyone.
    fn at(address: &str) -> Self {
        let inside = address.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'));
        match inside.unwrap_or(address).parse::<IpAddr>() {
            Ok(ip) if ip.is_unspecified() => Self::Everyone,
            Ok(ip) if ip == Ipv4Addr::LOCALHOST || ip == Ipv6Addr::LOCALHOST => Self::Server,
            _ => Self::Other,
        }
    }
}

/// What another service must have reached before this one starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Started,
    Healthy,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    /// Empty keeps the test of the image. `["NONE"]` switches it off.
    pub test: Vec<String>,
    pub interval_ms: u64,
    pub timeout_ms: u64,
    pub start_ms: u64,
    pub retries: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restart {
    #[default]
    Always,
    OnFailure,
    Never,
}

impl Service {
    /// Whether it keeps data, or uses a folder of its server. Docker Swarm would start it with an
    /// empty volume on another server, so it stays on its own one, and runs once.
    pub fn stays(&self) -> bool {
        self.mounts.iter().any(|mount| match &mount.from {
            From::Volume(_) => true,
            From::Project(_) => !mount.read_only,
            From::Server(path) => !(mount.read_only && HARMLESS.contains(&path.as_str())),
        })
    }

    /// How many containers of it run on Docker Swarm.
    pub fn on_swarm(&self) -> u32 {
        let once = self.stays() || self.restart == Restart::Never;
        if once { 1 } else { self.copies.unwrap_or(1) }
    }
}

/// Looks for variables without a value in all texts of a service.
fn note_missing(
    raw: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    missing: &RefCell<BTreeSet<String>>,
) {
    match raw {
        Value::String(text) => add_missing(text, env, missing),
        Value::Array(all) => all.iter().for_each(|one| note_missing(one, env, missing)),
        Value::Object(all) => all.values().for_each(|one| note_missing(one, env, missing)),
        _ => {}
    }
}

impl Project {
    /// `env` has the values for `${NAME}`.
    pub fn read(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Self> {
        Self::read_with(text, env, env)
    }

    /// The same, where `real` knows which values there are, because `env` makes some up.
    pub(super) fn read_with(
        text: &str,
        env: &dyn Fn(&str) -> Option<String>,
        real: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        // Every value comes through here, so one count is enough for the whole file.
        let left = Cell::new(Some(MOST_FILLED_IN));
        let used = RefCell::new(BTreeSet::new());
        let counted = |name: &str| {
            let left_before = left.get()?;
            let value = env(name)?;
            left.set(left_before.checked_sub(value.len()));
            left.get()?;
            used.borrow_mut().insert(value.clone());
            Some(value)
        };
        // Only whether there is a value matters here. Each one is asked for once and then kept as
        // one character, because a long value that is used often would be copied every time.
        let seen = RefCell::new(BTreeMap::new());
        let short = |name: &str| {
            left.get()?;
            if let Some(known) = seen.borrow().get(name) {
                return Option::clone(known);
            }
            let value = real(name).map(|value| value.chars().take(1).collect::<String>());
            seen.borrow_mut().insert(name.to_owned(), value.clone());
            value
        };
        let project = Self::read_all(text, &counted, &short);
        if left.get().is_none() {
            return Err(wrong("The file is too large with its env vars filled in."));
        }
        project.map_err(|error| wrong(without(error.public_message(), &used.borrow())))
    }

    /// `short` is `env` with only the start of each value, and without the limit.
    fn read_all(
        text: &str,
        env: &dyn Fn(&str) -> Option<String>,
        short: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let raw = parse(text)?;
        let raw = raw.as_object().ok_or_else(|| wrong("This is not a Compose file."))?;
        for name in raw.keys() {
            let known =
                ["services", "volumes", "networks", "secrets", "configs", "version", "name"];
            if !known.contains(&name.as_str()) && !name.starts_with("x-") {
                return Err(wrong(format!("\"{name}\" at the top of the file is not supported.")));
            }
        }
        let mut project = Self::default();
        let missing = RefCell::new(BTreeSet::new());
        let services = raw.get("services").and_then(Value::as_object);
        let services = services.filter(|all| !all.is_empty());
        let services = services.ok_or_else(|| wrong("The file has no services."))?;
        if services.len() > MOST_SERVICES {
            return Err(wrong(format!("The file has more than {MOST_SERVICES} services.")));
        }
        let known = Known::read(raw, env)?;
        // As in Docker Compose, this variable says which profiles start.
        let chosen = LazyCell::new(|| env(PROFILES).unwrap_or_default());
        let starts = |raw: &Value| {
            let own = raw.get("profiles").and_then(Value::as_array).filter(|all| !all.is_empty());
            own.is_none_or(|own| {
                let mut chosen = chosen.split(',').map(str::trim);
                chosen.any(|one| one == "*" || own.iter().any(|own| own == one))
            })
        };
        for (name, raw) in services {
            check_name(name)?;
            let mut reader = Reader { name, env, known: &known, project: &mut project };
            // Not started by Docker Compose either, unless a person asks for its profile.
            if !starts(raw) {
                reader.note("is left out, because it is in a profile");
                continue;
            }
            if let Some(service) = reader.service(raw)? {
                let used = raw.as_object().into_iter().flatten();
                used.filter(|(key, _)| !LEFT_OUT.contains(&key.as_str()) && !key.starts_with("x-"))
                    .for_each(|(_, value)| note_missing(value, short, &missing));
                project.services.insert(name.clone(), service);
            }
        }
        if project.services.is_empty() {
            return Err(wrong("The file has no services that start by themselves."));
        }
        project.forget_optional();
        project.note_networks(raw);
        project.check_order(services)?;
        project.mark_tasks();
        for kind in ["secrets", "configs"] {
            let all = raw.get(kind).and_then(Value::as_object).into_iter().flatten();
            all.filter_map(|(_, options)| options.get("content"))
                .for_each(|text| note_missing(text, short, &missing));
        }
        project.missing = missing.into_inner();
        Ok(project)
    }

    /// All services share the network of their environment. Says so where the file counts on
    /// something else, such as a database without a way to the internet.
    fn note_networks(&mut self, raw: &Map<String, Value>) {
        const ONE: &str = "All services of a project share the network of its environment";
        let is_on = |value: Option<&Value>| {
            value.is_some_and(|value| value == true || value == "true" || value.is_object())
        };
        let mut of_service: Vec<BTreeSet<&str>> = Vec::new();
        for (name, service) in raw.get("services").and_then(Value::as_object).into_iter().flatten()
        {
            if !self.services.contains_key(name) {
                continue;
            }
            let networks = service.get("networks");
            of_service.push(match networks {
                Some(Value::Object(all)) if !all.is_empty() => {
                    all.keys().map(String::as_str).collect()
                }
                Some(Value::Array(all)) if !all.is_empty() => {
                    all.iter().filter_map(Value::as_str).collect()
                }
                _ => ["default"].into(),
            });
            let fixed = ["ipv4_address", "ipv6_address"].into_iter().find(|key| {
                let mut all = networks.and_then(Value::as_object).into_iter().flatten();
                all.any(|(_, options)| options.get(key).is_some())
            });
            if let Some(key) = fixed {
                self.notes.push(format!("{ONE}, so {key} of the service {name} has no effect."));
            }
        }
        let used = |name: &String| of_service.iter().any(|all| all.contains(name.as_str()));
        let networks = raw.get("networks").and_then(Value::as_object).into_iter().flatten();
        for (name, options) in networks.filter(|(name, _)| used(name)) {
            if is_on(options.get("internal")) {
                self.notes.push(format!(
                    "{ONE}, so \"internal\" of the network {name} has no effect: its services can \
                     reach the internet."
                ));
            }
            if is_on(options.get("external")) {
                self.notes.push(format!(
                    "{ONE}, so \"external\" of the network {name} has no effect: its services \
                     cannot reach containers outside of Podnest there."
                ));
            }
        }
        let is_apart = |(at, one): (usize, &BTreeSet<&str>)| {
            of_service[at + 1..].iter().any(|other| one.is_disjoint(other))
        };
        if of_service.iter().enumerate().any(is_apart) {
            self.notes
                .push(format!("{ONE}, so services on separate networks can reach each other."));
        }
    }

    /// The service that builds the image of this one, if it has no `build` of its own. Both then run
    /// the same image, like with Docker Compose, and nobody is asked for it.
    pub fn built_by(&self, name: &str) -> Option<&str> {
        let service = self.services.get(name).filter(|service| service.build.is_none())?;
        let image = whole_name(service.image.as_deref()?);
        let mut builders = self.services.iter().filter(|(_, other)| other.build.is_some());
        let same = |other: &Service| other.image.as_deref().is_some_and(|i| whole_name(i) == image);
        builders.find(|(_, other)| same(other)).map(|(name, _)| name.as_str())
    }

    /// The folders of the server that it uses, apart from harmless ones. One that is only read ends
    /// with `:ro`.
    pub fn server_folders(&self) -> Vec<String> {
        let mut found: Vec<_> = self
            .services
            .values()
            .flat_map(|service| &service.mounts)
            .filter_map(|mount| match &mount.from {
                From::Server(path) if !(mount.read_only && HARMLESS.contains(&path.as_str())) => {
                    Some(format!("{path}{}", if mount.read_only { READ_ONLY } else { "" }))
                }
                _ => None,
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The services that run more than once on one server, and how often. The second part says for a
    /// person what becomes of `replicas`.
    pub fn copies(
        &self,
        open_ports: bool,
        tasks: &BTreeSet<String>,
    ) -> (BTreeMap<String, u32>, Vec<String>) {
        let (mut all, mut notes) = (BTreeMap::new(), Vec::new());
        for (name, service) in &self.services {
            let Some(wanted) = service.copies.filter(|copies| *copies > 1) else { continue };
            let copies = wanted.min(MOST_COPIES_HERE);
            let opens = open_ports && service.ports.iter().any(|port| port.opens().is_some());
            let once = if service.stays() {
                "it keeps data"
            } else if opens {
                "it opens a port of the server"
            } else if service.restart == Restart::Never || tasks.contains(name) {
                "it is a task"
            } else if (2..=copies).any(|copy| self.services.contains_key(&long_copy(name, copy))) {
                "another service has the name of a copy"
            } else {
                notes
                    .push(format!("{name} runs {copies} times. Each copy may use all its memory."));
                all.insert(name.clone(), copies);
                continue;
            };
            notes.push(format!("{name} runs once, because {once}."));
        }
        (all, notes)
    }

    /// Adds every copy as a service of its own. Their names have a dot, which no name in a file has.
    pub fn add_copies(&mut self, copies: &BTreeMap<String, u32>) {
        for (name, copies) in copies {
            let Some(service) = self.services.get(name).cloned() else { continue };
            for copy in 2..=*copies {
                self.services.insert(format!("{name}.{copy}"), service.clone());
            }
        }
    }

    /// How much memory, and thousandths of a processor core, all services may use together. A service
    /// without a limit gets `memory_mb`. Without a processor limit it may take everything, so then
    /// there is no sum. Each copy counts, on Docker Swarm or as in `copies`.
    pub fn totals(
        &self,
        memory_mb: u64,
        swarm: bool,
        copies: &BTreeMap<String, u32>,
    ) -> (u64, Option<u64>) {
        let of = |(name, service): (_, &Service)| match swarm {
            true => service.on_swarm(),
            false => copies.get(name).copied().unwrap_or(1),
        };
        // Those of `add_copies` are in the number of their original.
        let own = || self.services.iter().filter(|(name, _)| original(name) == name.as_str());
        let all = || own().map(|one| (one.1, of(one)));
        let memory = all().map(|(service, copies)| {
            service.memory_mb.unwrap_or(memory_mb).saturating_mul(copies.into())
        });
        let cpu = all().map(|(service, copies)| {
            service.cpu_milli.map(|milli| milli.saturating_mul(copies.into()))
        });
        (memory.fold(0, u64::saturating_add), cpu.sum())
    }

    /// The ones that are missing in a list like that of `server_folders`.
    pub fn folders_not_in(&self, allowed: &[String]) -> Vec<String> {
        let allowed: Vec<_> = allowed.iter().filter_map(|folder| server_folder(folder)).collect();
        let mut missing = self.server_folders();
        missing.retain(|folder| {
            let (path, read_only) = match folder.strip_suffix(READ_ONLY) {
                Some(path) => (path, true),
                None => (folder.as_str(), false),
            };
            // Who may write there may also read.
            !allowed.iter().any(|(other, only_read)| other == path && (read_only || !only_read))
        });
        missing
    }

    /// The ports of the server that it asks for, and whether each is UDP.
    pub fn server_ports(&self) -> BTreeSet<(u16, bool)> {
        let ports = self.services.values().flat_map(|service| &service.ports);
        ports.filter_map(|port| Some((port.opens()?, port.udp))).collect()
    }

    /// Fails if a path leads further up than `levels` folders above the Compose file.
    pub fn check_inside(&self, levels: usize) -> Result<()> {
        for (name, service) in &self.services {
            let mut paths: Vec<(&str, &str)> = Vec::new();
            if let Some(build) = &service.build {
                paths.push(("build", &build.context));
                if let Dockerfile::Project(path) = &build.dockerfile {
                    paths.push(("dockerfile", path));
                }
                paths.extend(build.secrets.values().filter_map(|secret| match secret {
                    BuildSecret::Path(path) => Some(("secrets", path.as_str())),
                    BuildSecret::Text(_) => None,
                }));
            }
            paths.extend(service.env_files.iter().map(|file| ("env_file", file.path.as_str())));
            paths.extend(service.mounts.iter().filter_map(|mount| match &mount.from {
                From::Project(path) => Some(("volumes", path.as_str())),
                _ => None,
            }));
            let is_outside = |path: &str| above(path).is_some_and(|(up, _)| up > levels);
            if let Some((key, _)) = paths.into_iter().find(|(_, path)| is_outside(path)) {
                return Err(wrong(format!(
                    "The service {name} uses a path in {key} that is outside the project."
                )));
            }
        }
        Ok(())
    }

    /// Fails if a port has an address in front that Podnest would have to ignore. Only for a project
    /// whose ports are opened.
    pub fn check_ports(&self) -> Result<()> {
        for (name, service) in &self.services {
            let other =
                |port: &&PublishedPort| port.opens().is_some() && port.open_to == OpenTo::Other;
            if let Some(port) = service.ports.iter().find(other) {
                // The address may come from a secret, so it is not repeated.
                return Err(wrong(format!(
                    "The service {name} opens its port {} at one address of the server. Podnest can \
                     open a port to everyone, or only on the server itself with 127.0.0.1 in front. \
                     Change the address or remove it.",
                    port.container
                )));
            }
        }
        Ok(())
    }

    /// The names of the services, each after the ones it waits for.
    pub fn order(&self) -> Vec<&str> {
        let mut order: Vec<&str> = Vec::new();
        while order.len() < self.services.len() {
            let ready = self.services.iter().find(|(name, service)| {
                !order.contains(&name.as_str())
                    && service.after.keys().all(|name| order.contains(&name.as_str()))
            });
            // `read` refused circles, so there is always one.
            let Some((name, _)) = ready else { break };
            order.push(name);
        }
        order
    }

    /// The service visitors should see, if only one can be meant.
    pub fn guess_web(&self) -> Option<Web> {
        let only = |ports: &dyn Fn(&Service) -> Vec<u16>| {
            let mut found: Vec<Web> = self
                .services
                .iter()
                .filter_map(|(name, service)| {
                    let mut ports = ports(service);
                    ports.retain(|port| !DATABASES.contains(port));
                    Some(Web::new(name, *ports.first()?))
                })
                .collect();
            (found.len(), found.pop())
        };
        let opened = |service: &Service| {
            service.ports.iter().filter(|port| !port.udp).map(|port| port.container).collect()
        };
        match only(&opened) {
            (0, _) => {}
            (1, web) => return web,
            _ => return None,
        }
        match only(&|service| service.expose.clone()) {
            (1, web) => web,
            _ => None,
        }
    }

    /// Nobody waits for a service that does not start, if the file says that it may be missing.
    fn forget_optional(&mut self) {
        let there: BTreeSet<_> = self.services.keys().cloned().collect();
        for service in self.services.values_mut() {
            let optional = &service.optional;
            service.after.retain(|name, _| there.contains(name) || !optional.contains(name));
        }
    }

    fn check_order(&self, all: &Map<String, Value>) -> Result<()> {
        for (name, service) in &self.services {
            for other in service.after.keys().chain(service.links.iter().map(|(other, _)| other)) {
                if other == name || !self.services.contains_key(other) {
                    let left_out = if all.contains_key(other) { ", which is left out" } else { "" };
                    return Err(wrong(format!(
                        "The service {name} needs the service {other}{left_out}, but it does not \
                         start with this file."
                    )));
                }
            }
        }
        if self.order().len() < self.services.len() {
            return Err(wrong("Some services wait for each other in a circle (depends_on)."));
        }
        Ok(())
    }

    /// Whether two places had the same volume before `once_shared` gave one of them its own.
    pub fn shares_volumes(&self) -> bool {
        !self.once_shared.is_empty()
    }

    /// Gives every place the volume that it had before, where its data is.
    pub fn share_volumes(&mut self) {
        for (name, usual) in &self.once_shared {
            self.volumes.remove(name);
            self.volumes.insert(usual.clone());
            for mount in self.services.values_mut().flat_map(|service| &mut service.mounts) {
                if mount.from == From::Volume(name.clone()) {
                    mount.from = From::Volume(usual.clone());
                }
            }
        }
    }

    /// Whether this service may be one that runs once, such as a migration: its file does not say
    /// that it starts again, and nobody can connect to it. Docker Compose runs it once.
    pub fn may_run_once(&self, name: &str) -> bool {
        self.services.get(name).is_some_and(|service| {
            service.restart == Restart::Always
                && !service.names_restart
                && service.ports.is_empty()
                && service.expose.is_empty()
                && service.health.is_none()
        })
    }

    /// Starts services again only after an error, so that one that ended well stays so.
    pub fn run_once<'a>(&mut self, names: impl IntoIterator<Item = &'a String>) {
        for name in names {
            if self.may_run_once(name)
                && let Some(service) = self.services.get_mut(name)
            {
                service.restart = Restart::OnFailure;
            }
        }
    }

    /// A service whose end somebody waits for must not be started again after it.
    fn mark_tasks(&mut self) {
        let done = |service: &Service| {
            let done = service.after.iter().filter(|(_, after)| **after == After::Done);
            done.map(|(name, _)| name.clone()).collect::<Vec<_>>()
        };
        let tasks: Vec<String> = self.services.values().flat_map(done).collect();
        for name in tasks {
            if let Some(service) = self.services.get_mut(&name)
                && service.restart == Restart::Always
            {
                service.restart = Restart::Never;
            }
        }
    }
}

/// The service in the file that this one is a copy of, or the service itself.
pub fn original(name: &str) -> &str {
    name.split_once('.').map_or(name, |(name, _)| name)
}

/// A copy's name where a dot has another meaning, such as in the network.
pub fn long_copy(name: &str, copy: impl std::fmt::Display) -> String {
    format!("{name}-copy-{copy}")
}

/// Names become part of container names. Caddy finds an app as `<container>.<network>`, so a dot
/// could lead another project's visitors here.
fn check_name(name: &str) -> Result<()> {
    if name.contains('.') {
        return Err(wrong(format!("The name \"{name}\" has a dot, which is not allowed.")));
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.len() > 63
        || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !name.chars().all(plain)
    {
        return Err(wrong(format!(
            "The name \"{name}\" is not allowed. Use up to 63 letters, digits, - and _."
        )));
    }
    Ok(())
}

pub(super) fn parse(text: &str) -> Result<Value> {
    if text.len() > MOST_BYTES {
        return Err(wrong("The file is larger than 1 MB."));
    }
    let options = serde_saphyr::options! { with_snippet: false };
    serde_saphyr::from_str_with_options(text, options)
        .map_err(|error| wrong(format!("The file cannot be read: {error}")))
}

/// The volumes, secrets and configs at the top of the file.
struct Known {
    volumes: BTreeSet<String>,
    files: BTreeMap<(&'static str, String), Content>,
}

#[derive(Clone)]
enum Content {
    Path(String),
    Text(Secret),
    /// Refused only when it is used.
    Not(String),
}

impl Known {
    fn read(raw: &Map<String, Value>, env: &dyn Fn(&str) -> Option<String>) -> Result<Self> {
        let mut volumes = BTreeSet::new();
        for (name, options) in map(raw.get("volumes"), "volumes")? {
            for (key, value) in options.as_object().into_iter().flatten() {
                let empty = value.is_null() || value.as_object().is_some_and(Map::is_empty);
                let fine = match key.as_str() {
                    "name" | "labels" => true,
                    "driver" => value == "local",
                    "external" => value == false,
                    _ => empty || key.starts_with("x-"),
                };
                if !fine {
                    return Err(wrong(format!(
                        "The volume {name} uses {key}, which is not supported."
                    )));
                }
            }
            volumes.insert(name.clone());
        }
        let mut files = BTreeMap::new();
        for kind in ["secrets", "configs"] {
            for (name, options) in map(raw.get(kind), kind)? {
                let get = |key: &str| options.get(key).and_then(Value::as_str);
                let content = if let Some(path) = get("file") {
                    match path_from_file(&fill(path, env)?) {
                        Some(path) => Content::Path(path),
                        None => Content::Not("is outside the project's folder".into()),
                    }
                } else if let Some(text) = get("content") {
                    Content::Text(fill(text, env)?.into())
                } else if let Some(variable) = get("environment") {
                    match env(variable) {
                        Some(value) => Content::Text(value.into()),
                        None => Content::Not(format!("needs the variable {variable}")),
                    }
                } else {
                    Content::Not("is external, which is not supported".into())
                };
                files.insert((kind, name.clone()), content);
            }
        }
        Ok(Self { volumes, files })
    }
}

struct Reader<'a> {
    name: &'a str,
    env: &'a dyn Fn(&str) -> Option<String>,
    known: &'a Known,
    project: &'a mut Project,
}

impl Reader<'_> {
    /// `None` if the file asks for no container of it.
    fn service(&mut self, raw: &Value) -> Result<Option<Service>> {
        let raw = raw.as_object().ok_or_else(|| self.wrong("has no settings"))?;
        let mut service = Service::default();
        let mut stopped = false;
        for (key, value) in raw {
            if value.is_null() || key.starts_with("x-") {
                continue;
            }
            match key.as_str() {
                "image" => service.image = Some(self.text(key, value)?),
                "build" => service.build = Some(self.build(value)?),
                "entrypoint" => service.entrypoint = Some(self.words(key, value)?),
                "command" => service.command = Some(self.words(key, value)?),
                "environment" => service.env = self.variables(value)?,
                "env_file" => service.env_files = self.env_files(value)?,
                "volumes" => {
                    for value in self.list(key, value)? {
                        self.mount(value, &mut service)?;
                    }
                }
                "secrets" | "configs" => {
                    for value in self.list(key, value)? {
                        self.content(key, value, &mut service)?;
                    }
                }
                "tmpfs" => {
                    for text in self.texts(key, value)? {
                        let (path, options) = text.split_once(':').unwrap_or((&text, ""));
                        service.tmpfs.insert(path.to_owned(), options.to_owned());
                    }
                }
                "ports" => {
                    for value in self.list(key, value)? {
                        self.port(value, &mut service.ports)?;
                    }
                }
                "expose" => {
                    for text in self.texts(key, value)? {
                        let port = text.split(['/', '-']).next().and_then(|port| port.parse().ok());
                        service.expose.push(port.ok_or_else(|| self.not_right(key))?);
                    }
                }
                "depends_on" => {
                    service.after = self.after(value)?;
                    let may_be_missing = |(name, options): (&String, &Value)| {
                        (options.get("required")? == false).then(|| name.clone())
                    };
                    let all = value.as_object().into_iter().flatten();
                    service.optional = all.filter_map(may_be_missing).collect();
                }
                "healthcheck" => service.health = Some(self.health(value)?),
                "container_name" => {
                    let name = self.text(key, value)?;
                    self.add_name(name, &mut service)?;
                }
                "networks" => self.networks(value, &mut service)?,
                "links" => {
                    for text in self.texts(key, value)? {
                        let (other, name) = text.split_once(':').unwrap_or((&text, &text));
                        self.name(name)?;
                        service.links.push((other.to_owned(), name.to_owned()));
                    }
                }
                "restart" => {
                    service.names_restart = true;
                    service.restart = match &*self.text(key, value)? {
                        "no" | "false" => Restart::Never,
                        text if text.starts_with("on-failure") => Restart::OnFailure,
                        "always" | "unless-stopped" => Restart::Always,
                        _ => return Err(self.not_right(key)),
                    }
                }
                "deploy" => stopped = self.deploy(value, &mut service)?,
                "mem_limit" => service.memory_mb = Some(self.megabytes(key, value)?),
                "cpus" => service.cpu_milli = self.cpus(key, value)?,
                "hostname" => service.hostname = Some(self.text(key, value)?),
                "user" => service.user = Some(self.text(key, value)?),
                "working_dir" => service.working_dir = Some(self.text(key, value)?),
                "shm_size" => service.shm_bytes = Some(self.bytes(key, value)?),
                "ulimits" => service.ulimits = self.ulimits(value)?,
                "sysctls" => service.sysctls = self.sysctls(value)?,
                "extra_hosts" => {
                    service.hosts = self.pairs(key, value)?.into_iter().map(joined).collect();
                }
                "cap_drop" => service.drop_rights = self.rights(key, value)?,
                "cap_add" => {
                    service.add_rights = self.rights(key, value)?;
                    let extra = service.add_rights.iter().find(|r| !USUAL_RIGHTS.contains(&&***r));
                    if let Some(right) = extra {
                        let why = "which could give it control over the server";
                        return Err(self.wrong(format!("asks for the right {right}, {why}")));
                    }
                }
                "security_opt" => {
                    // Every container has this one.
                    let fine = |text: &String| {
                        ["no-new-privileges", "no-new-privileges:true"].contains(&text.as_str())
                    };
                    if !self.texts(key, value)?.iter().all(fine) {
                        return Err(self.power(key));
                    }
                }
                "init" => service.init = self.yes(key, value)?,
                "tty" => service.tty = self.yes(key, value)?,
                "stdin_open" => service.stdin = self.yes(key, value)?,
                "read_only" => service.read_only = self.yes(key, value)?,
                "stop_signal" => service.stop_signal = Some(self.text(key, value)?),
                "stop_grace_period" => {
                    let seconds = self.milliseconds(key, value)? / 1000;
                    service.stop_seconds = Some(seconds.clamp(1, 600) as u32);
                }
                "privileged" if !self.yes(key, value)? => {}
                "network_mode" if value == "bridge" => {}
                "profiles" => {}
                key if LEFT_OUT.contains(&key) => {
                    if key != "labels" {
                        self.note(format!("does not use {key}"));
                    }
                }
                "privileged"
                | "network_mode"
                | "pid"
                | "ipc"
                | "uts"
                | "userns_mode"
                | "cgroup"
                | "cgroup_parent"
                | "devices"
                | "device_cgroup_rules" => {
                    return Err(self.power(key));
                }
                key => return Err(self.wrong(format!("uses {key}, which is not supported"))),
            }
        }
        if service.image.is_none() && service.build.is_none() {
            return Err(self.wrong("has no image"));
        }
        if service.image.as_ref().is_some_and(|image| odd(image)) && service.build.is_none() {
            return Err(self.not_right("image"));
        }
        // Two things in one place are a mistake that Docker explains badly.
        let mut targets = BTreeSet::new();
        for mount in &service.mounts {
            if !targets.insert(mount.target.trim_end_matches('/')) {
                let target = &mount.target;
                return Err(self.wrong(format!("has two volumes in the same place, {target}")));
            }
        }
        Ok((!stopped).then_some(service))
    }

    fn build(&self, value: &Value) -> Result<Build> {
        let mut build = Build {
            context: String::new(),
            dockerfile: Dockerfile::Context("Dockerfile".into()),
            args: BTreeMap::new(),
            target: None,
            secrets: BTreeMap::new(),
        };
        let context = |text: String| {
            let remote = text.contains("://") || text.starts_with("git@");
            if remote {
                return Err(self.wrong("has a build that is not in the project's folder"));
            }
            self.inside("build", &text)
        };
        let Some(options) = value.as_object() else {
            build.context = context(self.text("build", value)?)?;
            return Ok(build);
        };
        for (key, value) in options {
            match key.as_str() {
                "context" => build.context = context(self.text(key, value)?)?,
                "dockerfile" => {
                    let path = self.inside(key, &self.text(key, value)?)?;
                    build.dockerfile = if above(&path).is_none() {
                        Dockerfile::Context(path)
                    } else {
                        let start = options.get("context").map(|value| self.text(key, value));
                        let start = start.transpose()?.unwrap_or_default();
                        let path = format!("{start}/{}", self.text(key, value)?);
                        let path = path.strip_prefix('/').unwrap_or(&path);
                        Dockerfile::Project(self.inside(key, path)?)
                    };
                }
                "dockerfile_inline" => {
                    build.dockerfile = Dockerfile::Text(self.text(key, value)?);
                }
                "args" => {
                    build.args = self.pairs(key, value)?.into_iter().collect();
                    // They change how it is built. One opens the build cache of other projects.
                    let own = |name: &&String| name.to_ascii_uppercase().starts_with("BUILDKIT_");
                    if let Some(name) = build.args.keys().find(own) {
                        let message =
                            format!("has the build argument {name}, which is not allowed");
                        return Err(self.wrong(message));
                    }
                }
                "target" => {
                    let stage = self.text(key, value)?;
                    let plain = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
                    let starts = stage.starts_with(|c: char| c.is_ascii_alphanumeric());
                    if !stage.is_empty() && !(starts && stage.chars().all(plain)) {
                        return Err(self.not_right(key));
                    }
                    build.target = Some(stage).filter(|stage| !stage.is_empty());
                }
                "secrets" => {
                    for value in self.list(key, value)? {
                        let (name, secret) = self.build_secret(value)?;
                        build.secrets.insert(name, secret);
                    }
                }
                "labels" | "cache_from" | "cache_to" | "pull" | "tags" | "platforms"
                | "no_cache" => {}
                _ if value.is_null() || key.starts_with("x-") => {}
                key => {
                    let message = format!("has a build with {key}, which is not supported");
                    return Err(self.wrong(message));
                }
            }
        }
        Ok(build)
    }

    /// The name that the Dockerfile uses, and the value.
    fn build_secret(&self, value: &Value) -> Result<(String, BuildSecret)> {
        let of = |name: &str| value.get(name).and_then(Value::as_str);
        let name = value.as_str().or_else(|| of("source"));
        let name = name.ok_or_else(|| self.not_right("secrets"))?;
        let target = of("target").unwrap_or(name);
        // It is an argument of the build program.
        let plain = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
        if target.is_empty() || !target.chars().all(plain) {
            return Err(self.not_right("secrets"));
        }
        let secret = match self.known.files.get(&("secrets", name.to_owned())) {
            None => return Err(self.wrong(format!("uses {name}, which is not in secrets"))),
            Some(Content::Not(why)) => {
                return Err(self.wrong(format!("uses {name} from secrets, which {why}")));
            }
            Some(Content::Path(path)) => BuildSecret::Path(path.clone()),
            Some(Content::Text(text)) => BuildSecret::Text(text.clone()),
        };
        Ok((target.to_owned(), secret))
    }

    fn variables(&self, value: &Value) -> Result<BTreeMap<String, Secret>> {
        let mut all = BTreeMap::new();
        if let Some(values) = value.as_object() {
            for (name, value) in values {
                let value = match value {
                    Value::Null => (self.env)(name),
                    value => Some(self.text("environment", value)?),
                };
                all.extend(value.map(|value| (fill(name, self.env).ok(), value)));
            }
        } else {
            for text in self.texts("environment", value)? {
                match text.split_once('=') {
                    Some((name, value)) => all.insert(Some(name.to_owned()), value.to_owned()),
                    None => (self.env)(&text).and_then(|value| all.insert(Some(text), value)),
                };
            }
        }
        Ok(all.into_iter().filter_map(|(name, value)| Some((name?, value.into()))).collect())
    }

    fn env_files(&self, value: &Value) -> Result<Vec<EnvFile>> {
        let one = std::slice::from_ref(value);
        let all = value.as_array().map_or(one, |all| all);
        all.iter()
            .map(|value| {
                let path = value.get("path").unwrap_or(value);
                let required = value.get("required").and_then(Value::as_bool).unwrap_or(true);
                let path = self.inside("env_file", &self.text("env_file", path)?)?;
                Ok(EnvFile { path, required })
            })
            .collect()
    }

    fn mount(&mut self, value: &Value, service: &mut Service) -> Result<()> {
        let key = "volumes";
        let (kind, source, target, read_only) = if let Some(options) = value.as_object() {
            for (key, value) in options {
                let known = ["type", "source", "src", "target", "dst", "destination", "read_only"];
                let harmless = ["bind", "volume", "tmpfs", "consistency"];
                let sub = value.get("subpath").is_some() || value.get("propagation").is_some();
                if sub || !known.contains(&key.as_str()) && !harmless.contains(&key.as_str()) {
                    return Err(
                        self.wrong(format!("has a volume with {key}, which is not supported"))
                    );
                }
            }
            let get = |names: &[&str]| names.iter().find_map(|name| options.get(*name));
            let text = |names| get(names).map(|value| self.text(key, value)).transpose();
            let kind = text(&["type"])?.unwrap_or_else(|| "volume".into());
            let target = text(&["target", "dst", "destination"])?;
            let read_only = match get(&["read_only"]) {
                Some(value) => self.yes(key, value)?,
                None => false,
            };
            (kind, text(&["source", "src"])?, target, read_only)
        } else {
            let raw = value.as_str().ok_or_else(|| self.not_right(key))?;
            let text = fill(raw, self.env)?;
            let mut parts = text.split(':');
            let (first, second, options) = (parts.next(), parts.next(), parts.next());
            if parts.next().is_some() {
                return Err(self.not_right(key));
            }
            let read_only = options.is_some_and(|all| all.split(',').any(|one| one == "ro"));
            match second {
                Some(target) => {
                    let source = first.unwrap_or_default().to_owned();
                    let bind = source.starts_with(['/', '.', '~']);
                    let kind = if bind { "bind" } else { "volume" };
                    (kind.to_owned(), Some(source), Some(target.to_owned()), read_only)
                }
                None => ("volume".to_owned(), None, first.map(str::to_owned), read_only),
            }
        };
        let target = target.filter(|target| target.starts_with('/') && !target.contains("/../"));
        let target = target.ok_or_else(|| self.not_right(key))?;
        let from = match (&*kind, source) {
            ("tmpfs", _) => {
                service.tmpfs.insert(target, String::new());
                return Ok(());
            }
            ("bind", Some(source)) if source.starts_with('/') => {
                let raw = value.as_str().or_else(|| {
                    let source = value.get("source").or_else(|| value.get("src"));
                    source.and_then(Value::as_str)
                });
                if raw.is_none_or(|raw| raw.split(':').next().unwrap_or_default().contains('$')) {
                    return Err(self.wrong(
                        "uses a folder of the server that comes from a variable. It must be \
                         written out",
                    ));
                }
                let source = server_path(&source).ok_or_else(|| self.not_right(key))?;
                if source.ends_with("/docker.sock") {
                    return Err(self.power("the Docker socket"));
                }
                From::Server(source)
            }
            ("bind", Some(source)) => {
                if source.starts_with('~') {
                    return Err(self.wrong("uses the folder ~, which does not exist here"));
                }
                From::Project(self.inside(key, &source)?)
            }
            ("volume", Some(name)) => {
                if !self.known.volumes.contains(&name) {
                    let end = "which is not in the file's list of volumes";
                    return Err(self.wrong(format!("uses the volume {name}, {end}")));
                }
                self.project.volumes.insert(name.clone());
                From::Volume(name)
            }
            ("volume", None) => {
                // It has no name. With one, its data stays when the container is replaced.
                let path = target.trim_matches('/').replace('/', "-");
                let usual = format!("{}-{path}", self.name);
                let place = (self.name.to_owned(), target.clone());
                let is_taken = self.known.volumes.contains(&usual)
                    || self.project.unnamed.get(&usual).is_some_and(|other| *other != place);
                let name = if is_taken {
                    let hash = Sha256::digest(format!("{}:{target}", self.name));
                    let hash: String =
                        hash.iter().take(4).map(|byte| format!("{byte:02x}")).collect();
                    let name = format!("{usual}-{hash}");
                    self.project.once_shared.insert(name.clone(), usual);
                    name
                } else {
                    self.project.unnamed.insert(usual.clone(), place);
                    usual
                };
                self.project.volumes.insert(name.clone());
                From::Volume(name)
            }
            _ => return Err(self.not_right(key)),
        };
        let mount = ServiceMount { from, target, read_only };
        if !service.mounts.contains(&mount) {
            service.mounts.push(mount);
        }
        Ok(())
    }

    fn content(&mut self, kind: &str, value: &Value, service: &mut Service) -> Result<()> {
        let of = |name: &str| value.get(name).and_then(Value::as_str);
        let name = value.as_str().or_else(|| of("source")).ok_or_else(|| self.not_right(kind))?;
        let kind = if kind == "secrets" { "secrets" } else { "configs" };
        let folder = if kind == "secrets" { "/run/secrets/" } else { "/" };
        let target = of("target").unwrap_or(name);
        let target =
            if target.starts_with('/') { target.to_owned() } else { format!("{folder}{target}") };
        let path = match self.known.files.get(&(kind, name.to_owned())) {
            None => return Err(self.wrong(format!("uses {name}, which is not in {kind}"))),
            Some(Content::Not(why)) => {
                return Err(self.wrong(format!("uses {name} from {kind}, which {why}")));
            }
            Some(Content::Path(path)) => path.clone(),
            Some(Content::Text(text)) => {
                check_name(name)?;
                let path = format!(".podnest/{kind}/{name}");
                self.project.files.insert(path.clone(), text.clone());
                path
            }
        };
        service.mounts.push(ServiceMount { from: From::Project(path), target, read_only: true });
        Ok(())
    }

    fn port(&self, value: &Value, ports: &mut Vec<PublishedPort>) -> Result<()> {
        let wrong = || self.not_right("ports");
        let (address, server, container, protocol) = if value.is_object() {
            let get =
                |name: &str| value.get(name).map(|value| self.text("ports", value)).transpose();
            let container = get("target")?.ok_or_else(wrong)?;
            (get("host_ip")?, get("published")?, container, get("protocol")?)
        } else {
            let text = self.text("ports", value)?;
            let (ports, protocol) = match text.split_once('/') {
                Some((ports, protocol)) => (ports.to_owned(), Some(protocol.to_owned())),
                None => (text, None),
            };
            let mut parts = ports.rsplitn(3, ':').map(str::to_owned);
            let container = parts.next().unwrap_or_default();
            let server = parts.next();
            // What is left may have colons of its own, such as [::1].
            (parts.next(), server, container, protocol)
        };
        let range = |text: &str| -> Result<(u16, u16)> {
            let (from, to) = text.split_once('-').unwrap_or((text, text));
            let from = from.parse::<u16>().ok().filter(|port| *port > 0).ok_or_else(wrong)?;
            let to = to.parse::<u16>().ok().filter(|to| *to >= from).ok_or_else(wrong)?;
            Ok((from, to))
        };
        let udp = match protocol.as_deref() {
            None | Some("tcp") => false,
            Some("udp") => true,
            _ => return Err(wrong()),
        };
        let open_to = address.as_deref().map_or(OpenTo::Everyone, OpenTo::at);
        let (from, to) = range(&container)?;
        let server = server.filter(|server| !server.is_empty());
        let server = server.map(|server| range(&server)).transpose()?;
        if to - from >= 100 {
            return Err(self.wrong("opens more than 100 ports at once"));
        }
        if server.is_some_and(|(first, last)| last - first != to - from) {
            return Err(wrong());
        }
        ports.extend((0..=to - from).map(|n| PublishedPort {
            container: from + n,
            server: server.map(|(first, _)| first + n),
            udp,
            open_to,
        }));
        Ok(())
    }

    fn after(&self, value: &Value) -> Result<BTreeMap<String, After>> {
        let Some(all) = value.as_object() else {
            let all = self.texts("depends_on", value)?;
            return Ok(all.into_iter().map(|name| (name, After::Started)).collect());
        };
        let mut after = BTreeMap::new();
        for (name, options) in all {
            let condition = options.get("condition").and_then(Value::as_str);
            let condition = match condition {
                None | Some("service_started") => After::Started,
                Some("service_healthy") => After::Healthy,
                Some("service_completed_successfully") => After::Done,
                Some(_) => return Err(self.not_right("depends_on")),
            };
            after.insert(name.clone(), condition);
        }
        Ok(after)
    }

    fn health(&self, value: &Value) -> Result<Health> {
        let key = "healthcheck";
        let options = value.as_object().ok_or_else(|| self.not_right(key))?;
        let time = |name: &str, usual: u64| match options.get(name) {
            Some(value) => self.milliseconds(key, value),
            None => Ok(usual),
        };
        let mut test = match options.get("test") {
            None | Some(Value::Null) => Vec::new(),
            Some(value) if value.is_array() => self.texts(key, value)?,
            Some(value) => vec!["CMD-SHELL".into(), self.text(key, value)?],
        };
        if options.get("disable").is_some_and(|value| value == true) {
            test = vec!["NONE".into()];
        }
        if test.first().is_some_and(|kind| !["CMD", "CMD-SHELL", "NONE"].contains(&&**kind)) {
            return Err(self.not_right(key));
        }
        let retries = match options.get("retries") {
            Some(value) => self.text(key, value)?.parse().map_err(|_| self.not_right(key))?,
            None => 3,
        };
        Ok(Health {
            test,
            interval_ms: time("interval", 30_000)?,
            timeout_ms: time("timeout", 30_000)?,
            start_ms: time("start_period", 0)?,
            retries,
        })
    }

    /// All services of a project share its environment's network, so only the extra names count.
    fn networks(&self, value: &Value, service: &mut Service) -> Result<()> {
        for (_, options) in value.as_object().into_iter().flatten() {
            if let Some(names) = options.get("aliases") {
                for name in self.texts("networks", names)? {
                    self.add_name(name, service)?;
                }
            }
        }
        Ok(())
    }

    fn name(&self, name: &str) -> Result<()> {
        check_name(name).map_err(|error| self.wrong(format!("has a name problem. {error}")))
    }

    fn add_name(&self, name: String, service: &mut Service) -> Result<()> {
        self.name(&name)?;
        if !service.names.contains(&name) {
            service.names.push(name);
        }
        Ok(())
    }

    /// Whether the file asks for no container at all.
    fn deploy(&mut self, value: &Value, service: &mut Service) -> Result<bool> {
        let options = value.as_object().ok_or_else(|| self.not_right("deploy"))?;
        let mut stopped = false;
        for (key, value) in options {
            match key.as_str() {
                "replicas" => {
                    let copies = self.text("deploy", value)?.parse::<u32>().ok();
                    let copies = copies.filter(|copies| *copies <= MOST_COPIES);
                    service.copies = Some(copies.ok_or_else(|| self.not_right("deploy"))?);
                    match service.copies {
                        Some(0) => stopped = true,
                        Some(1) => {}
                        // `Project::copies` says what comes of it.
                        _ => {}
                    }
                }
                "resources" => {
                    if let Some(limits) = value.get("limits") {
                        if let Some(memory) = limits.get("memory") {
                            service.memory_mb = Some(self.megabytes("deploy", memory)?);
                        }
                        if let Some(cpus) = limits.get("cpus") {
                            service.cpu_milli = self.cpus("deploy", cpus)?;
                        }
                    }
                    let kept = value.get("reservations");
                    if kept.is_some_and(|kept| kept.get("devices").is_some()) {
                        return Err(self.power("devices"));
                    }
                }
                "restart_policy" => {
                    service.names_restart = true;
                    service.restart = match value.get("condition").and_then(Value::as_str) {
                        Some("none") => Restart::Never,
                        Some("on-failure") => Restart::OnFailure,
                        _ => Restart::Always,
                    }
                }
                "update_config" => {
                    service.stop_first =
                        value.get("order").is_some_and(|order| order == "stop-first");
                }
                // For a cluster.
                _ => {}
            }
        }
        Ok(stopped)
    }

    fn ulimits(&self, value: &Value) -> Result<Vec<(String, i64, i64)>> {
        let key = "ulimits";
        let options = value.as_object().ok_or_else(|| self.not_right(key))?;
        let number =
            |value: &Value| self.text(key, value)?.parse::<i64>().map_err(|_| self.not_right(key));
        let one = |(name, value): (&String, &Value)| match (value.get("soft"), value.get("hard")) {
            (Some(soft), Some(hard)) => Ok((name.clone(), number(soft)?, number(hard)?)),
            _ => number(value).map(|limit| (name.clone(), limit, limit)),
        };
        if let Some(name) = options.keys().find(|name| !ULIMITS.contains(&name.as_str())) {
            return Err(self.wrong(format!("changes the limit {name}, which is not supported")));
        }
        options.iter().map(one).collect()
    }

    fn sysctls(&self, value: &Value) -> Result<BTreeMap<String, String>> {
        let all = self.pairs("sysctls", value)?;
        // These count only inside the container's own network.
        if let Some((name, _)) = all.iter().find(|(name, _)| !name.starts_with("net.")) {
            return Err(self.wrong(format!("changes {name}, a setting of the whole server")));
        }
        Ok(all.into_iter().collect())
    }

    fn rights(&self, key: &str, value: &Value) -> Result<Vec<String>> {
        let plain = |right: String| {
            let right = right.to_ascii_uppercase();
            right.strip_prefix("CAP_").map(str::to_owned).unwrap_or(right)
        };
        Ok(self.texts(key, value)?.into_iter().map(plain).collect())
    }

    /// A command is a list, or one text with quotes as in a shell.
    fn words(&self, key: &str, value: &Value) -> Result<Vec<String>> {
        if value.is_array() {
            return self.texts(key, value);
        }
        split_words(&self.text(key, value)?).ok_or_else(|| self.not_right(key))
    }

    /// `NAME: value` or `- NAME=value`. Extra hosts are also written as `name:address`.
    fn pairs(&self, key: &str, value: &Value) -> Result<Vec<(String, String)>> {
        if let Some(all) = value.as_object() {
            let one = |(name, value): (&String, &Value)| {
                let value = match value {
                    Value::Null => (self.env)(name).unwrap_or_default(),
                    value => self.text(key, value)?,
                };
                Ok((name.clone(), value))
            };
            return all.iter().map(one).collect();
        }
        let sign = if key == "extra_hosts" { ['=', ':'] } else { ['=', '='] };
        let one = |text: String| match text.split_once(sign) {
            Some((name, value)) => (name.to_owned(), value.to_owned()),
            None => {
                let value = (self.env)(&text).unwrap_or_default();
                (text, value)
            }
        };
        Ok(self.texts(key, value)?.into_iter().map(one).collect())
    }

    fn list<'v>(&self, key: &str, value: &'v Value) -> Result<&'v Vec<Value>> {
        value.as_array().ok_or_else(|| self.not_right(key))
    }

    /// A list of texts, or one text alone.
    fn texts(&self, key: &str, value: &Value) -> Result<Vec<String>> {
        match value {
            Value::Array(all) => all.iter().map(|value| self.text(key, value)).collect(),
            value => Ok(vec![self.text(key, value)?]),
        }
    }

    fn text(&self, key: &str, value: &Value) -> Result<String> {
        match value {
            Value::String(text) => fill(text, self.env),
            Value::Number(number) => Ok(number.to_string()),
            Value::Bool(value) => Ok(value.to_string()),
            _ => Err(self.not_right(key)),
        }
    }

    fn yes(&self, key: &str, value: &Value) -> Result<bool> {
        match &*self.text(key, value)?.to_ascii_lowercase() {
            "true" | "yes" | "on" | "1" => Ok(true),
            "false" | "no" | "off" | "0" | "" => Ok(false),
            _ => Err(self.not_right(key)),
        }
    }

    fn cpus(&self, key: &str, value: &Value) -> Result<Option<u64>> {
        let cpus: f64 = self.text(key, value)?.parse().map_err(|_| self.not_right(key))?;
        if !(0.0..=1024.0).contains(&cpus) {
            return Err(self.not_right(key));
        }
        // 0 means no limit.
        Ok(Some((cpus * 1000.0) as u64).filter(|milli| *milli > 0))
    }

    fn megabytes(&self, key: &str, value: &Value) -> Result<u64> {
        Ok(self.bytes(key, value)?.div_ceil(1024 * 1024))
    }

    /// Such as `512m`, `1.5gb` or a number of bytes.
    fn bytes(&self, key: &str, value: &Value) -> Result<u64> {
        let text = self.text(key, value)?.trim().to_ascii_lowercase();
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
        let (number, unit) = text.split_at(end);
        let number: f64 = number.parse().map_err(|_| self.not_right(key))?;
        let shift = match unit.trim().trim_end_matches("ib").trim_end_matches('b') {
            "" => 0,
            "k" => 10,
            "m" => 20,
            "g" => 30,
            "t" => 40,
            _ => return Err(self.not_right(key)),
        };
        let bytes = number * f64::from(1u32 << (shift / 2)) * f64::from(1u32 << (shift / 2));
        Some(bytes as u64).filter(|bytes| *bytes <= MOST_MEMORY).ok_or_else(|| self.not_right(key))
    }

    /// Such as `1m30s`.
    fn milliseconds(&self, key: &str, value: &Value) -> Result<u64> {
        let text = self.text(key, value)?;
        let mut total = 0.0;
        let mut rest = text.trim();
        while !rest.is_empty() {
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let number: f64 = rest[..end].parse().map_err(|_| self.not_right(key))?;
            rest = &rest[end..];
            let end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
            let unit = match &rest[..end] {
                "ms" => 1.0,
                "s" => 1000.0,
                "m" => 60_000.0,
                "h" => 3_600_000.0,
                "us" | "µs" => 0.001,
                _ if number == 0.0 => 0.0,
                _ => return Err(self.not_right(key)),
            };
            total += number * unit;
            rest = &rest[end..];
        }
        Ok(total as u64)
    }

    fn inside(&self, key: &str, path: &str) -> Result<String> {
        path_from_file(path)
            .ok_or_else(|| self.wrong(format!("uses a path in {key} that is outside the project")))
    }

    fn note(&mut self, what: impl AsRef<str>) {
        self.project.notes.push(format!("The service {} {}.", self.name, what.as_ref()));
    }

    fn wrong(&self, what: impl AsRef<str>) -> Error {
        wrong(format!("The service {} {}.", self.name, what.as_ref().trim_end_matches('.')))
    }

    /// Without the value, because it may hold a secret.
    fn not_right(&self, key: &str) -> Error {
        self.wrong(format!("has a value in {key} that cannot be used"))
    }

    fn power(&self, key: &str) -> Error {
        self.wrong(format!("uses {key}, which could give it control over the server"))
    }
}

fn joined((name, value): (String, String)) -> String {
    format!("{name}:{value}")
}

fn map<'v>(value: Option<&'v Value>, what: &str) -> Result<Vec<(&'v String, &'v Value)>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(all)) => Ok(all.iter().collect()),
        Some(_) => Err(wrong(format!("\"{what}\" is not a list of names with settings."))),
    }
}

const READ_ONLY: &str = ":ro";

/// A folder of the server as the owner writes it, `/mnt/films` or `/mnt/films:ro`: its path, and
/// whether it can only be read.
pub fn server_folder(text: &str) -> Option<(String, bool)> {
    let (path, read_only) = match text.strip_suffix(READ_ONLY) {
        Some(path) => (path, true),
        None => (text, false),
    };
    Some((server_path(path)?, read_only))
}

/// The one way to write a path, so that two can be compared.
fn server_path(path: &str) -> Option<String> {
    let parts = path.strip_prefix('/')?.split('/').filter(|part| !matches!(*part, "" | "."));
    let parts: Vec<_> = parts.collect();
    let odd = path.chars().any(|c| c.is_control() || c == ':') || parts.contains(&"..");
    (!odd).then(|| format!("/{}", parts.join("/")))
}

/// What is above the folder of the Compose file, by how many folders up it starts. It is a path in
/// the project like all others, so nothing else has to know that it came from above.
const ABOVE: &str = ".podnest/above/";

/// A path that a Compose file names. It may lead out of the file's own folder, which only a
/// repository allows: `Project::check_inside`.
fn path_from_file(path: &str) -> Option<String> {
    let mut rest = path;
    let mut inside = Vec::new();
    let mut up = 0;
    if path.starts_with('/') {
        return None;
    }
    while !rest.is_empty() {
        let (part, after) = rest.split_once('/').unwrap_or((rest, ""));
        match part {
            "" | "." => {}
            ".." if inside.is_empty() => up += 1,
            ".." => _ = inside.pop(),
            part => inside.push(part),
        }
        rest = after;
    }
    let inside = project_path(&inside.join("/"))?;
    let path = if up == 0 { inside } else { format!("{ABOVE}{up}/{inside}") };
    Some(path.trim_end_matches('/').to_owned())
}

/// How many folders above the Compose file a path starts, and the rest of it. Nothing for one that
/// is in the file's own folder.
pub fn above(path: &str) -> Option<(usize, &str)> {
    let path = path.strip_prefix(ABOVE)?;
    let (up, rest) = path.split_once('/').unwrap_or((path, ""));
    Some((up.parse().ok().filter(|up| *up > 0)?, rest))
}

/// A path of the project as a person writes it, such as `./conf` or `../conf`.
pub fn shown_path(path: &str) -> String {
    match above(path) {
        Some((up, rest)) => format!("{}{rest}", "../".repeat(up)).trim_end_matches('/').to_owned(),
        None => format!("./{path}"),
    }
}

/// A path without `.` that stays inside the project. Empty is the project's folder itself.
pub fn project_path(path: &str) -> Option<String> {
    if path.starts_with('/') || path.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// An image by a name that two ways to write it share, such as `shop` and `docker.io/shop:latest`.
fn whole_name(image: &str) -> String {
    let hub = ["docker.io/", "index.docker.io/"];
    let name = hub.iter().find_map(|hub| image.strip_prefix(hub)).unwrap_or(image);
    let name = name.strip_prefix("library/").unwrap_or(name);
    let last = name.rsplit('/').next().unwrap_or(name);
    format!("{name}{}", if last.contains([':', '@']) { "" } else { ":latest" })
}

/// Docker gets this as an argument.
fn odd(text: &str) -> bool {
    text.is_empty()
        || text.starts_with('-')
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Splits a command like a shell does, without running anything. `None` if a quote stays open.
pub(crate) fn split_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"'), '\\') => match chars.next()? {
                c @ ('"' | '\\' | '$' | '`') => word.get_or_insert_default().push(c),
                '\n' => {}
                c => word.get_or_insert_default().extend(['\\', c]),
            },
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '\\') => match chars.next()? {
                '\n' => {}
                c => word.get_or_insert_default().push(c),
            },
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

/// A message can name what is wrong, but never the value of an env var, whole or in part.
fn without(mut message: String, values: &BTreeSet<String>) -> String {
    // Searching takes longer the longer both are. Only a very long name makes such a message, and
    // the end of a value must not stay, so it is not cut.
    if message.len() > LONGEST_MESSAGE {
        return "Something in the file is far too long to be right.".to_owned();
    }
    let parts = |value: &str| -> Vec<String> {
        value.split([':', '=', ',', '/', ' ', '\n']).map(str::to_owned).collect()
    };
    let mut all: Vec<String> = values.iter().flat_map(|value| parts(value)).collect();
    all.extend(values.iter().cloned());
    // Shorter ones are no secrets, and are in many words.
    all.retain(|value| value.len() >= 6);
    all.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    all.dedup();
    for value in all {
        message = message.replace(&value, "…").replace(&value.to_ascii_uppercase(), "…");
    }
    message
}

pub(super) fn wrong(message: impl Into<String>) -> Error {
    Error::invalid("compose", message)
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod tests;
