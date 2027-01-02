//! What a container may not ask for, checked before Docker sees it.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path, PathBuf},
};

use podnest_core::{
    ContainerSpec, Error, Extras, Port, Result, VolumeOwner, container::is_private_folder,
};

use crate::gpu::look::is_card_id;

/// Docker refuses less than this.
const LEAST_MEMORY_MB: u64 = 6;
/// 4 TB. Docker counts in bytes, and a number that is too large would become no limit at all.
const MOST_MEMORY_MB: u64 = 4_194_304;

/// Harmless to read, and many ready-made services ask for them. They need no permission.
const ALLOWED: &[&str] = &["/etc/localtime", "/etc/timezone"];

/// `private` adds the folders of this install to the built-in ones.
pub fn check(spec: &ContainerSpec, private: &[PathBuf]) -> Result<()> {
    check_name("name", &spec.name)?;
    for alias in &spec.aliases {
        check_name("aliases", alias)?;
    }
    if spec.memory_mb < LEAST_MEMORY_MB {
        return Err(Error::invalid("memory_mb", "An app needs a memory limit of at least 6 MB."));
    }
    let known = !(spec.aliases.is_empty() && spec.ports.is_empty() && spec.extras.links.is_empty());
    if spec.offline && known {
        return Err(Error::invalid(
            "offline",
            "A container without a network cannot have names or ports in it.",
        ));
    }
    if spec.host_network.is_some() {
        check_host_network(spec, known)?;
    }
    if spec.memory_mb > MOST_MEMORY_MB {
        return Err(Error::invalid("memory_mb", "No app can have more than 4 TB of memory."));
    }
    // Docker also takes numbers and `all` here.
    if !spec.extras.gpus.iter().all(|id| is_card_id(id)) {
        return Err(Error::invalid("gpus", "A graphics card is named by its ID."));
    }
    for (i, port) in spec.ports.iter().enumerate() {
        if port.container == 0 || port.server == 0 {
            return Err(Error::invalid("ports", "A port is a number from 1 to 65535."));
        }
        let every = port.address.is_some_and(|address| address.is_unspecified());
        if every || (port.local_only && port.address.is_some()) {
            return Err(Error::invalid("ports", "A port has one address of the server."));
        }
        // Refused even while Caddy is stopped, because it could not start again.
        if [80, 443].contains(&port.server) {
            return Err(Error::invalid(
                "ports",
                format!("The server's port {} is needed for all websites.", port.server),
            ));
        }
        let twice = |other: &Port| (other.server, other.udp) == (port.server, port.udp);
        if spec.ports[..i].iter().any(twice) {
            return Err(Error::invalid("ports", "A port can be opened only once."));
        }
    }
    for (name, value) in &spec.env {
        // Checked here because Docker's own message about these repeats the value.
        if name.is_empty() || name.contains(['=', '\0']) || value.expose().contains('\0') {
            return Err(Error::invalid(
                "env",
                format!(
                    "The variable \"{}\" has a name or value no app can receive.",
                    name.escape_debug()
                ),
            ));
        }
    }
    for mount in &spec.mounts {
        if mount.source.starts_with('/') {
            if mount.read_only && ALLOWED.contains(&mount.source.as_str()) {
                continue;
            }
            check_folder(&mount.source, private)?;
            // The list of private folders can never be complete: a person's home may hold the keys
            // to the server. So only the Owner may choose a folder at all.
            if !spec.server_folders {
                return Err(Error::Forbidden { permission: "servers.mount".into() });
            }
        } else {
            check_volume(&mount.source)?;
        }
    }
    // Anything else was not checked for the environment that it belongs to.
    let mounted = |volume: &str| spec.mounts.iter().any(|mount| mount.source == volume);
    for VolumeOwner { volume, .. } in &spec.extras.owners.0 {
        check_volume(volume)?;
        if !mounted(volume) {
            return Err(Error::invalid("mounts", "Only a volume of the container has an owner."));
        }
    }
    check_extras(&spec.extras)
}

/// Docker refuses some of this too, but not all, and its messages are not for people.
fn check_host_network(spec: &ContainerSpec, known: bool) -> Result<()> {
    let wrong = |why: &str| Err(Error::invalid("host_network", why));
    if known || spec.offline {
        return wrong("A container in the server's own network has no names and ports of its own.");
    }
    // They would count for the whole server.
    if !spec.extras.sysctls.is_empty() {
        return wrong("A container in the server's own network cannot change network settings.");
    }
    if spec.extras.keep_rights.iter().any(|right| right == LOW_PORTS) {
        return wrong("A container in the server's own network cannot open ports below 1024.");
    }
    Ok(())
}

/// The right to open ports below 1024. In the server's own network that could be those of SSH, of
/// all websites or of a name server.
pub(super) const LOW_PORTS: &str = "NET_BIND_SERVICE";

/// Rights every container has by itself. A project may drop all rights and keep some of these.
const USUAL_RIGHTS: &[&str] = &[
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

/// Others, such as `rtprio`, let an app take from the whole server.
const ULIMITS: &[&str] = &["core", "memlock", "nofile", "nproc", "stack"];

fn check_extras(extras: &Extras) -> Result<()> {
    for (container, name) in &extras.links {
        check_name("links", container)?;
        check_name("links", name)?;
    }
    for part in &extras.parts {
        check_volume(&part.volume)?;
        let inside = Path::new(&part.path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if !inside {
            return Err(Error::invalid("mounts", "A path in a volume must stay inside it."));
        }
    }
    if let Some(right) = extras.keep_rights.iter().find(|r| !USUAL_RIGHTS.contains(&r.as_str())) {
        return Err(Error::invalid("cap_add", format!("An app cannot have the right {right}.")));
    }
    let ulimit = extras.ulimits.iter().find(|(name, ..)| !ULIMITS.contains(&name.as_str()));
    if let Some((name, ..)) = ulimit {
        return Err(Error::invalid("ulimits", format!("An app cannot change the limit {name}.")));
    }
    if let Some(name) = extras.sysctls.keys().find(|name| !name.starts_with("net.")) {
        return Err(Error::invalid("sysctls", format!("An app cannot change {name}.")));
    }
    Ok(())
}

/// Marks Podnest's own helpers. The uninstaller removes everything that has it.
const PART: &str = "dev.podnest.part";

/// The labels a container gets from its specification and its image. Docker Compose and the
/// uninstaller find Podnest's own parts by their labels, so an app must not look like one.
pub fn check_labels(
    asked: &BTreeMap<String, String>,
    image: &HashMap<String, String>,
) -> Result<HashMap<String, String>> {
    if image.keys().any(|name| name.starts_with(PART)) {
        return Err(Error::invalid(
            "image",
            format!("The image has the label {PART}, which is kept for Podnest. Please remove it."),
        ));
    }
    // Docker always copies the image's labels. They can only be emptied, not left out.
    let emptied = image
        .keys()
        .filter(|name| name.starts_with("com.docker.") || name.starts_with("dev.podnest."))
        .map(|name| (name.clone(), String::new()));
    let asked = asked
        .iter()
        .filter(|(name, _)| !name.starts_with("com.docker.") && !name.starts_with(PART))
        .map(|(name, value)| (name.clone(), value.clone()));
    Ok(emptied.chain(asked).collect())
}

fn is_plain(name: &str, also: &[char]) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || also.contains(&c))
}

pub(super) fn check_name(field: &str, name: &str) -> Result<()> {
    if !is_plain(name, &['-', '_']) {
        return Err(Error::invalid(
            field,
            format!("\"{name}\" cannot be a container's name. Use letters, digits, - and _."),
        ));
    }
    // Docker compares names without looking at capitals.
    if name.to_ascii_lowercase().starts_with("podnest-") {
        return Err(Error::invalid(
            field,
            format!("\"{name}\" cannot be used, because podnest- is kept for Podnest's own parts."),
        ));
    }
    Ok(())
}

fn check_volume(name: &str) -> Result<()> {
    if is_plain(name, &['-', '_', '.']) {
        return Ok(());
    }
    Err(Error::invalid(
        "mounts",
        format!("\"{name}\" is neither a volume's name nor a folder that starts with /."),
    ))
}

fn check_folder(source: &str, private: &[PathBuf]) -> Result<()> {
    if is_private_folder(source, private) {
        return Err(Error::invalid(
            "mounts",
            format!("An app cannot use the server's folder {source}, because it is private."),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use podnest_core::{Mount, VolumePart};

    use super::*;

    #[test]
    fn an_offline_container_has_no_names_or_ports() {
        let spec = || ContainerSpec {
            name: "check".into(),
            memory_mb: 64,
            offline: true,
            ..Default::default()
        };
        check(&spec(), &[]).unwrap();
        check(&ContainerSpec { aliases: vec!["db".into()], ..spec() }, &[]).unwrap_err();
        let ports = vec![Port { container: 5432, server: 5432, ..Port::default() }];
        check(&ContainerSpec { ports, ..spec() }, &[]).unwrap_err();
    }

    #[test]
    fn a_container_in_the_servers_network_gives_up_what_would_count_for_the_server() {
        let spec = || ContainerSpec {
            name: "home".into(),
            memory_mb: 64,
            host_network: Some("svc_1".into()),
            ..Default::default()
        };
        check(&spec(), &[]).unwrap();
        let wrong: [&dyn Fn(&mut ContainerSpec); 6] = [
            &|spec| spec.offline = true,
            &|spec| spec.aliases = vec!["home".into()],
            &|spec| spec.ports = vec![Port { container: 1, server: 8123, ..Port::default() }],
            &|spec| spec.extras.links = vec![("db-1".into(), "db".into())],
            &|spec| spec.extras.sysctls = [("net.ipv4.ip_forward".into(), "1".into())].into(),
            &|spec| spec.extras.keep_rights = vec![LOW_PORTS.into()],
        ];
        for (n, change) in wrong.into_iter().enumerate() {
            let mut spec = spec();
            change(&mut spec);
            assert_eq!(check(&spec, &[]).unwrap_err().code(), "invalid", "{n}");
        }
    }

    fn mounting(source: &str) -> Result<()> {
        mounting_as(source, true, true)
    }

    fn mounting_as(source: &str, server_folders: bool, read_only: bool) -> Result<()> {
        let mount = Mount { source: source.into(), target: "/x".into(), read_only };
        let spec = ContainerSpec {
            name: "app".into(),
            memory_mb: 64,
            mounts: vec![mount],
            server_folders,
            ..Default::default()
        };
        check(&spec, &["/srv/podnest/data".into()])
    }

    #[test]
    fn folders_that_control_the_server_cannot_be_mounted() {
        for source in [
            "/",
            "/var",
            "/var/run/docker.sock",
            "/run/docker.sock",
            "//run/./docker.sock",
            "/srv/x/../../run/docker.sock",
            "/etc/shadow",
            "/proc/1/root",
            "/var/lib/docker/volumes/other/_data",
            "/srv",
            "/srv/podnest",
            "/srv/podnest/data/secret.key",
        ] {
            assert_eq!(mounting(source).unwrap_err().code(), "invalid", "{source}");
        }
    }

    #[test]
    fn other_folders_and_volumes_can_be_mounted() {
        for source in ["/mnt/films", "/srv/podnest-films", "vol_01abc", "my.data"] {
            mounting(source).unwrap();
        }
        for source in ["", "../x", "a/b", "a:b", ".hidden"] {
            assert_eq!(mounting(source).unwrap_err().code(), "invalid", "{source}");
        }
    }

    #[test]
    fn a_folder_needs_permission_and_a_volume_does_not() {
        for source in ["/mnt/films", "/home/me/.ssh"] {
            assert_eq!(mounting_as(source, false, true).unwrap_err().code(), "forbidden");
        }
        mounting_as("vol_01abc", false, false).unwrap();
        // Many ready-made services read the server's time zone. Changing it is another matter.
        mounting_as("/etc/localtime", false, true).unwrap();
        assert_eq!(mounting_as("/etc/localtime", true, false).unwrap_err().code(), "invalid");
    }

    #[test]
    fn extras_give_no_power() {
        let check_with = |change: &dyn Fn(&mut Extras)| {
            let mut spec =
                ContainerSpec { name: "app".into(), memory_mb: 64, ..Default::default() };
            change(&mut spec.extras);
            check(&spec, &[])
        };
        let part = |path: &str| VolumePart {
            volume: "vol_1".into(),
            path: path.into(),
            target: "/x".into(),
            read_only: false,
        };
        check_with(&|extras| {
            extras.links = vec![("db-1".into(), "db".into())];
            extras.parts = vec![part("files/a.conf")];
            extras.drop_rights = vec!["ALL".into()];
            extras.keep_rights = vec!["CHOWN".into()];
            extras.sysctls = [("net.core.somaxconn".into(), "9".into())].into();
        })
        .unwrap();
        let wrong: [&dyn Fn(&mut Extras); 8] = [
            &|extras| extras.ulimits = vec![("rtprio".into(), 99, 99)],
            &|extras| extras.links = vec![("db".into(), "web.podnest-env_1".into())],
            &|extras| extras.links = vec![("podnest-web".into(), "web".into())],
            &|extras| extras.parts = vec![part("../x")],
            &|extras| extras.parts = vec![part("/etc")],
            &|extras| extras.keep_rights = vec!["SYS_ADMIN".into()],
            &|extras| extras.keep_rights = vec!["NET_RAW".into()],
            &|extras| extras.sysctls = [("kernel.core_pattern".into(), "x".into())].into(),
        ];
        for (n, change) in wrong.into_iter().enumerate() {
            assert_eq!(check_with(change).unwrap_err().code(), "invalid", "{n}");
        }
    }

    #[test]
    fn memory_always_has_a_limit() {
        // The last one becomes 0 in bytes, which is no limit for Docker.
        for memory_mb in [0, 5, MOST_MEMORY_MB + 1, 1 << 44] {
            let spec = ContainerSpec { name: "app".into(), memory_mb, ..Default::default() };
            assert_eq!(check(&spec, &[]).unwrap_err().code(), "invalid", "{memory_mb}");
        }
    }

    #[test]
    fn a_port_is_opened_once() {
        let opening = |ports: &[(u16, u16)]| {
            let port =
                |&(container, server): &(u16, u16)| Port { container, server, ..Port::default() };
            let ports = ports.iter().map(port).collect();
            check(
                &ContainerSpec { name: "db".into(), memory_mb: 64, ports, ..Default::default() },
                &[],
            )
        };
        opening(&[(5432, 5432), (8080, 15432)]).unwrap();
        // One port of a container can have several on the server.
        opening(&[(1, 2000), (1, 2001)]).unwrap();
        for ports in [[(1, 2000), (2, 2000)], [(1, 2000), (1, 2000)]] {
            assert_eq!(opening(&ports).unwrap_err().code(), "invalid");
        }
    }

    #[test]
    fn podnests_own_names_are_kept_for_podnest() {
        for name in ["podnest-web", "Podnest-Caddy", "a.b", "", "-a", "a b", "é"] {
            let spec = ContainerSpec { name: name.into(), memory_mb: 64, ..Default::default() };
            assert_eq!(check(&spec, &[]).unwrap_err().code(), "invalid", "{name}");
        }
        for name in ["my-shop", "Web_1", "podnest", "0a"] {
            let spec = ContainerSpec { name: name.into(), memory_mb: 64, ..Default::default() };
            check(&spec, &[]).unwrap();
        }
    }
}
