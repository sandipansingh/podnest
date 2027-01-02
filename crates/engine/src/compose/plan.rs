//! From a service in a Compose file to a container.

use std::{collections::BTreeMap, hash::Hash};

use podnest_actions::areas::{
    compose::{After, From, OpenTo, Restart, Service, long_copy, original},
    services::Found,
};
use podnest_core::{ContainerSpec, Error, Extras, HealthTest, Mount, Port, Result, VolumePart};
use podnest_db::entities::volumes;
use sha2::{Digest, Sha256};

use super::{
    COMPOSE,
    files::{FOLDER, LIVE, content},
    version::Version,
};
use crate::{deploy::SERVICE, host::ContainerState};

/// The label with a fingerprint of everything a container was made from.
pub(crate) const MADE_FROM: &str = "dev.podnest.made-from";
/// The label with a fingerprint of the project's files that a container sees.
pub(super) const FILES: &str = "dev.podnest.files";
/// The label with the network name of one container, if visitors reach it by that.
pub(super) const DOOR: &str = "dev.podnest.door";
/// The longest name that Caddy can look up.
const LONGEST_NAME: usize = 63;

pub(crate) struct Planned {
    /// Its name in the file.
    pub name: String,
    pub spec: ContainerSpec,
    pub after: BTreeMap<String, After>,
    pub restart: Restart,
    /// A page that keeps no data, so two of it can run while visitors move over.
    pub can_overlap: bool,
}

/// The name of a container in Docker. It has no dot, and it is the same in every version.
pub(crate) fn container_name(service_id: &str, name: &str) -> String {
    let copy = name.split_once('.').map(|(name, copy)| long_copy(name, copy));
    let name = copy.as_deref().unwrap_or(name);
    let full = format!("{service_id}-{name}");
    if full.len() <= LONGEST_NAME {
        return full;
    }
    let hash = hex(&Sha256::digest(name))[..12].to_owned();
    let room = LONGEST_NAME.saturating_sub(service_id.len() + hash.len() + 2);
    format!("{service_id}-{}-{hash}", &name[..name.len().min(room)])
}

/// The name of a container that starts while the one before still runs.
pub(super) fn next_name(service_id: &str, name: &str) -> String {
    format!("next-{}", container_name(service_id, name))
}

/// The name of the one before, from when the next takes over until it is gone.
pub(super) fn last_name(service_id: &str, name: &str) -> String {
    format!("last-{}", container_name(service_id, name))
}

/// Whether it is there only during an update, next to the one with the usual name.
pub(crate) fn is_beside(state: &ContainerState) -> bool {
    ["next-", "last-"].iter().any(|start| state.name.starts_with(start))
}

/// The containers of a version, in the order in which they start.
pub(crate) fn plan(
    found: &Found,
    version: &Version,
    volumes: &BTreeMap<String, volumes::Model>,
) -> Result<Vec<Planned>> {
    let order = version.project.order();
    order.into_iter().map(|name| planned(found, version, volumes, name)).collect()
}

fn planned(
    found: &Found,
    version: &Version,
    volumes: &BTreeMap<String, volumes::Model>,
    name: &str,
) -> Result<Planned> {
    let settings = &version.settings;
    let service = version.project.services.get(name).ok_or_else(|| Error::not_found("service"))?;
    let image = version.image_of(&found.service.id, name)?;
    let volume = |name: &str| volumes.get(name).map(|row| row.id.clone()).unwrap_or_default();
    let mut mounts = Vec::new();
    let mut parts = Vec::new();
    for mount in &service.mounts {
        let (target, read_only) = (mount.target.clone(), mount.read_only);
        let source = match &mount.from {
            From::Volume(name) => volume(name),
            From::Server(path) => path.clone(),
            From::Project(path) => {
                let path = format!("{LIVE}/{path}").trim_end_matches('/').to_owned();
                parts.push(VolumePart { volume: volume(FOLDER), path, target, read_only });
                continue;
            }
        };
        mounts.push(Mount { source, target, read_only });
    }
    let mut ports: Vec<Port> = Vec::new();
    for port in service.ports.iter().filter(|_| settings.open_ports) {
        let Some(server) = port.opens() else { continue };
        let local_only = match port.open_to {
            OpenTo::Everyone => false,
            OpenTo::Server => true,
            // Refused before a deploy. A version from before stays closed there, not wider open.
            OpenTo::Other => continue,
        };
        let all = settings.opens_all_ports;
        let twice = |other: &Port| match all {
            true => (other.server, other.udp) == (server, port.udp),
            false => other.container == port.container,
        };
        if (all || !port.udp) && !ports.iter().any(twice) {
            let udp = port.udp;
            ports.push(Port {
                container: port.container,
                server,
                local_only,
                udp,
                ..Port::default()
            });
        }
    }
    let mut spec = ContainerSpec {
        name: container_name(&found.service.id, name),
        image,
        env: version.env_of(name)?,
        entrypoint: service.entrypoint.clone(),
        command: service.command.clone(),
        environment_id: found.service.environment_id.clone(),
        offline: false,
        host_network: None,
        // Others in the environment reach it by this name, so two projects can both have a `db`.
        aliases: vec![format!("{}--{}", found.service.slug, original(name))],
        mounts,
        server_folders: version.project.folders_not_in(&settings.server_folders).is_empty(),
        ports,
        memory_mb: service.memory_mb.unwrap_or(settings.memory_mb),
        cpu_milli: service.cpu_milli,
        labels: BTreeMap::from([
            (SERVICE.to_owned(), found.service.id.clone()),
            (COMPOSE.to_owned(), name.to_owned()),
        ]),
        restart: service.restart != Restart::Never,
        extras: Extras { links: links(found, version, name), parts, ..extras(service) },
    };
    let shared = container_name(&found.service.id, original(name));
    if shared != spec.name {
        // Docker then leads to all of them in turn.
        spec.aliases.push(shared);
    }
    // Also if it is no website: then its container was made before that was known.
    let mut pages = settings.web.iter().chain(&settings.not_a_website);
    if pages.clone().next().is_some_and(|web| web.service == original(name)) {
        spec.aliases.push(found.service.slug.clone());
    }
    // The same image has another name in each version.
    let image = settings.image_ids.get(original(name)).unwrap_or(&spec.image);
    let made_from = fingerprint((name, service), &spec, image, version);
    spec.labels.insert(MADE_FROM.to_owned(), made_from);
    spec.labels.insert(FILES.to_owned(), files_seen(service, version));
    if let Some(door) = settings.doors.get(original(name)) {
        open_door(&mut spec, door);
    }
    let is_page = pages.any(|web| web.service == original(name));
    let keeps_nothing = service.mounts.iter().all(|mount| match &mount.from {
        From::Project(path) => mount.read_only || version.files.contains_key(path),
        From::Volume(_) | From::Server(_) => false,
    });
    let can_overlap = is_page && keeps_nothing && spec.ports.is_empty() && !service.stop_first;
    Ok(Planned {
        name: name.to_owned(),
        spec,
        after: service.after.clone(),
        restart: service.restart,
        can_overlap,
    })
}

/// Gives a container a network name that no other one has.
pub(super) fn open_door(spec: &mut ContainerSpec, door: &str) {
    if let Some(old) = spec.labels.insert(DOOR.to_owned(), door.to_owned()) {
        spec.aliases.retain(|alias| *alias != old);
    }
    // Else visitors come to a copy before it was looked at.
    if let Some((service, name)) = spec.labels.get(SERVICE).zip(spec.labels.get(COMPOSE))
        && original(name) != name
    {
        let shared = container_name(service, original(name));
        spec.aliases.retain(|alias| *alias != shared);
    }
    spec.aliases.push(door.to_owned());
}

fn files_seen(service: &Service, version: &Version) -> String {
    let mut hash = Fingerprint::default();
    add_files(&mut hash, service, version);
    hex(&hash.0.finalize())
}

fn add_files(hash: &mut Fingerprint, service: &Service, version: &Version) {
    for mount in &service.mounts {
        if let From::Project(path) = &mount.from {
            for file in content(&version.files, path) {
                hash.add(&file);
            }
        }
    }
}

/// The names that this service uses for the others, and for itself.
fn links(found: &Found, version: &Version, name: &str) -> Vec<(String, String)> {
    let mut all: BTreeMap<String, String> = BTreeMap::new();
    // The names of services win over what they call themselves besides.
    for (other, service) in &version.project.services {
        if original(other) != other {
            continue;
        }
        let container = container_name(&found.service.id, other);
        all.extend(service.names.iter().map(|name| (name.clone(), container.clone())));
    }
    let in_file = |name: &&String| original(name) == name.as_str();
    for other in version.project.services.keys().filter(in_file) {
        all.insert(other.clone(), container_name(&found.service.id, other));
    }
    let own = version.project.services.get(name).map(|service| service.links.as_slice());
    for (other, name) in own.unwrap_or_default() {
        all.insert(name.clone(), container_name(&found.service.id, other));
    }
    all.into_iter().map(|(name, container)| (container, name)).collect()
}

fn extras(service: &Service) -> Extras {
    Extras {
        health: service.health.as_ref().map(|health| HealthTest {
            test: health.test.clone(),
            interval_ms: health.interval_ms,
            timeout_ms: health.timeout_ms,
            start_ms: health.start_ms,
            retries: health.retries,
        }),
        tmpfs: service.tmpfs.clone(),
        user: service.user.clone(),
        working_dir: service.working_dir.clone(),
        hostname: service.hostname.clone(),
        shm_bytes: service.shm_bytes,
        ulimits: service.ulimits.clone(),
        sysctls: service.sysctls.clone(),
        hosts: service.hosts.clone(),
        drop_rights: service.drop_rights.clone(),
        keep_rights: service.add_rights.clone(),
        init: service.init,
        tty: service.tty,
        stdin: service.stdin,
        read_only: service.read_only,
        stop_signal: service.stop_signal.clone(),
        stop_seconds: service.stop_seconds,
        only_after_failure: service.restart == Restart::OnFailure,
        ..Default::default()
    }
}

/// Changes when the container must be made again.
fn fingerprint(
    (part, service): (&str, &Service),
    spec: &ContainerSpec,
    image: &str,
    version: &Version,
) -> String {
    let mut hash = Fingerprint::default();
    let ContainerSpec {
        name,
        image: _,
        env,
        entrypoint,
        command,
        environment_id,
        // Never set for a project.
        offline: _,
        host_network: _,
        aliases,
        mounts,
        server_folders: _,
        ports,
        memory_mb,
        cpu_milli,
        labels: _,
        restart,
        extras,
    } = spec;
    hash.add(&(name, image, entrypoint, command, environment_id, aliases));
    hash.add(&(memory_mb, cpu_milli, restart, extras));
    for (name, value) in env {
        hash.add(&(name, value.expose()));
    }
    for mount in mounts {
        hash.add(&(&mount.source, &mount.target, mount.read_only));
    }
    for port in ports {
        hash.add(&(port.container, port.server));
        // Only then, so that an update of Podnest does not restart all other projects.
        if port.local_only {
            hash.add(&"local_only");
        }
        if port.udp {
            hash.add(&"udp");
        }
    }
    add_files(&mut hash, service, version);
    if let Some(at) = version.restarted_at {
        hash.add(&at);
    }
    if let Some(at) = version.parts_restarted_at.get(original(part)) {
        hash.add(&("part", at));
    }
    hex(&hash.0.finalize())
}

/// Not the standard library's, because that one may give another number after an update.
#[derive(Default)]
struct Fingerprint(Sha256);

impl Fingerprint {
    fn add(&mut self, value: &impl Hash) {
        value.hash(self);
    }
}

impl std::hash::Hasher for Fingerprint {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        0
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_names_are_short_and_different() {
        assert_eq!(container_name("svc_1", "web"), "svc_1-web");
        let long = |end: &str| container_name("svc_12345678901234567890", &("x".repeat(60) + end));
        assert_eq!(long("a").len(), LONGEST_NAME);
        assert_ne!(long("a"), long("b"));
        // A dot would be the start of the network's name.
        assert_eq!(container_name("svc_1", "web.2"), "svc_1-web-copy-2");
    }

    #[test]
    fn a_service_keeps_all_of_its_time_to_stop() {
        let text = "services: {db: {image: postgres, stop_grace_period: 5m}}";
        let file = podnest_actions::areas::compose::Project::read(text, &|_| None).unwrap();
        assert_eq!(extras(&file.services["db"]).stop_seconds, Some(300));
    }

    #[test]
    fn a_fingerprint_stays_the_same_and_sees_the_borders() {
        let of = |value: &[&str]| {
            let mut hash = Fingerprint::default();
            hash.add(&value);
            hex(&hash.0.finalize())
        };
        // Written down, so that an update of Podnest does not restart every project by accident.
        assert_eq!(of(&["ab", "c"])[..16], *"867e011c7d21edc5");
        assert_ne!(of(&["ab", "c"]), of(&["a", "bc"]));
    }
}
