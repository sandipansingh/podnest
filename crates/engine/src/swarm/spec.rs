//! From a planned container to a service of Docker Swarm.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bollard::models::{
    EndpointSpec, EndpointSpecModeEnum, Limit, Mount, MountTmpfsOptions, MountType,
    NetworkAttachmentConfig, ServiceSpec, ServiceSpecMode, ServiceSpecModeReplicated,
    ServiceSpecModeReplicatedJob, ServiceSpecUpdateConfig,
    ServiceSpecUpdateConfigFailureActionEnum, ServiceSpecUpdateConfigOrderEnum, TaskSpec,
    TaskSpecContainerSpec, TaskSpecContainerSpecPrivileges, TaskSpecLogDriver, TaskSpecPlacement,
    TaskSpecResources, TaskSpecRestartPolicy, TaskSpecRestartPolicyConditionEnum,
};
use podnest_core::{ContainerSpec, Error, Extras, Result};

use super::{MADE_FROM, SWARM, network};
use crate::host::{
    MOST_PROCESSES, RIGHTS_NO_APP_HAS, check, check_labels, labels, to_health, to_mount, to_part,
    to_ulimits,
};

const SECOND: i64 = 1_000_000_000;
const STOP_SECONDS: u32 = 10;
/// Raise it when the same input gives another service, so that running ones are made again.
const FORM: u32 = 1;

/// Everything about a service that is not in its container.
pub(super) struct Wanted<'a> {
    pub service_id: &'a str,
    pub spec: &'a ContainerSpec,
    /// What `spec` was made from.
    pub made_from: &'a str,
    /// The ID of the image. By name, every server would ask Docker Hub for it.
    pub image_id: &'a str,
    pub image_labels: &'a HashMap<String, String>,
    pub copies: u32,
    /// It ends, and is not started again.
    pub is_task: bool,
    /// The only server it may run on.
    pub node: Option<&'a str>,
    /// The names that the other services use for it.
    pub names: &'a BTreeSet<String>,
}

/// The names of each container, from what the containers call each other. Containers of a project
/// each have their own list outside of a Swarm. Here all share one, so a name must mean one thing.
pub(super) fn names<'a>(
    specs: impl Iterator<Item = &'a ContainerSpec>,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut owners: BTreeMap<&str, &str> = BTreeMap::new();
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for spec in specs {
        for (container, name) in &spec.extras.links {
            if owners.insert(name, container).is_some_and(|other| other != container) {
                return Err(Error::conflict(format!(
                    "Two services of this project are called {name}. On a Docker Swarm each needs \
                     a name of its own."
                )));
            }
            names.entry(container.clone()).or_default().insert(name.clone());
        }
    }
    Ok(names)
}

pub(super) fn service(wanted: &Wanted<'_>) -> Result<ServiceSpec> {
    let Wanted { service_id, spec, .. } = wanted;
    // Never a folder of a server, whatever the project may do without a Swarm.
    check(&ContainerSpec { server_folders: false, ..(*spec).clone() }, &[])?;
    if !spec.ports.is_empty() {
        return Err(Error::conflict("A project on a Docker Swarm cannot open ports."));
    }
    // A Swarm takes no such thing, and it must not get lost quietly.
    if spec.offline || spec.host_network.is_some() || !spec.extras.gpus.is_empty() {
        return Err(Error::conflict(
            "A project on a Docker Swarm cannot use a graphics card, be without a network or use the \
             server's own.",
        ));
    }
    let _ = every_field;
    if !wanted.image_id.starts_with("sha256:") {
        return Err(Error::conflict("The image is not on the server."));
    }
    let made_from = fingerprint(wanted);
    let own = labels(&spec.environment_id);
    let mut container_labels = check_labels(&spec.labels, wanted.image_labels)?;
    container_labels.extend(own.clone());
    container_labels.insert(SWARM.to_owned(), spec.name.clone());
    container_labels.insert(MADE_FROM.to_owned(), made_from.clone());

    let mut constraints = vec![format!("node.labels.{}==1", network::node_label(service_id))];
    constraints.extend(wanted.node.map(|node| format!("node.id=={node}")));
    let task = TaskSpec {
        container_spec: Some(container(wanted, container_labels)),
        resources: Some(TaskSpecResources {
            limits: Some(Limit {
                memory_bytes: Some(spec.memory_mb as i64 * 1024 * 1024),
                nano_cpus: spec.cpu_milli.map(|milli| milli as i64 * 1_000_000),
                pids: Some(MOST_PROCESSES),
            }),
            ..Default::default()
        }),
        restart_policy: Some(TaskSpecRestartPolicy {
            condition: Some(
                match (spec.restart && !wanted.is_task, spec.extras.only_after_failure) {
                    (false, _) => TaskSpecRestartPolicyConditionEnum::NONE,
                    (true, true) => TaskSpecRestartPolicyConditionEnum::ON_FAILURE,
                    (true, false) => TaskSpecRestartPolicyConditionEnum::ANY,
                },
            ),
            delay: Some(2 * SECOND),
            ..Default::default()
        }),
        placement: Some(TaskSpecPlacement { constraints: Some(constraints), ..Default::default() }),
        networks: Some(vec![NetworkAttachmentConfig {
            target: Some(network::between(service_id)),
            aliases: Some(wanted.names.iter().cloned().collect()),
            ..Default::default()
        }]),
        log_driver: Some(TaskSpecLogDriver {
            name: Some("json-file".into()),
            options: Some(HashMap::from([
                ("max-size".into(), "10m".into()),
                ("max-file".into(), "3".into()),
            ])),
        }),
        ..Default::default()
    };
    let mode = if wanted.is_task {
        let once =
            ServiceSpecModeReplicatedJob { max_concurrent: Some(1), total_completions: Some(1) };
        ServiceSpecMode { replicated_job: Some(once), ..Default::default() }
    } else {
        let replicas = Some(wanted.copies.into());
        let copies = ServiceSpecModeReplicated { replicas };
        ServiceSpecMode { replicated: Some(copies), ..Default::default() }
    };
    let mut service_labels = own;
    service_labels.insert(SWARM.to_owned(), spec.name.clone());
    service_labels.insert(crate::deploy::SERVICE.to_owned(), (*service_id).to_owned());
    service_labels.insert(MADE_FROM.to_owned(), made_from);
    Ok(ServiceSpec {
        name: Some(spec.name.clone()),
        labels: Some(service_labels),
        task_template: Some(task),
        mode: Some(mode),
        update_config: (!wanted.is_task).then(|| ServiceSpecUpdateConfig {
            parallelism: Some(1),
            // Podnest decides itself whether a version works, and brings the one before back.
            failure_action: Some(ServiceSpecUpdateConfigFailureActionEnum::CONTINUE),
            order: Some(if wanted.node.is_some() {
                // Two databases must never use one volume.
                ServiceSpecUpdateConfigOrderEnum::STOP_FIRST
            } else {
                ServiceSpecUpdateConfigOrderEnum::START_FIRST
            }),
            ..Default::default()
        }),
        // Without an address of its own, Docker cannot open a port for it on any server. Visitors
        // only come through Caddy, with the login gate and the rules of the site.
        endpoint_spec: Some(EndpointSpec { mode: Some(EndpointSpecModeEnum::DNSRR), ports: None }),
        ..Default::default()
    })
}

fn container(wanted: &Wanted<'_>, labels: HashMap<String, String>) -> TaskSpecContainerSpec {
    let spec = wanted.spec;
    let extras = &spec.extras;
    let env = spec.env.iter().map(|(name, value)| format!("{name}={}", value.expose()));
    let mut mounts: Vec<Mount> = spec.mounts.iter().map(to_mount).collect();
    mounts.extend(extras.parts.iter().map(to_part));
    mounts.extend(extras.tmpfs.iter().map(|(target, options)| in_memory(target, options)));
    if let Some(bytes) = extras.shm_bytes {
        mounts.push(in_memory("/dev/shm", &format!("size={bytes}")));
    }
    let mut drop_rights: Vec<String> = RIGHTS_NO_APP_HAS.map(str::to_owned).into();
    drop_rights.extend(extras.drop_rights.iter().cloned());
    TaskSpecContainerSpec {
        image: Some(wanted.image_id.to_owned()),
        labels: Some(labels),
        command: spec.entrypoint.clone(),
        args: spec.command.clone(),
        hostname: extras.hostname.clone(),
        env: Some(env.collect()),
        dir: extras.working_dir.clone(),
        user: extras.user.clone(),
        privileges: Some(TaskSpecContainerSpecPrivileges {
            no_new_privileges: Some(true),
            ..Default::default()
        }),
        tty: Some(extras.tty),
        open_stdin: Some(extras.stdin),
        read_only: Some(extras.read_only),
        mounts: Some(mounts),
        stop_signal: extras.stop_signal.clone(),
        stop_grace_period: Some(
            i64::from(extras.stop_seconds.unwrap_or(STOP_SECONDS)).saturating_mul(SECOND),
        ),
        healthcheck: extras.health.as_ref().map(to_health),
        hosts: Some(extras.hosts.iter().filter_map(|line| host_line(line)).collect()),
        init: Some(extras.init),
        sysctls: Some(extras.sysctls.clone().into_iter().collect()),
        capability_add: Some(extras.keep_rights.clone()),
        capability_drop: Some(drop_rights),
        ulimits: Some(to_ulimits(extras)),
        ..Default::default()
    }
}

/// Does nothing. It stops compiling when a container gets a new setting, so that whoever adds it
/// decides here what a Swarm does with it.
fn every_field(spec: ContainerSpec, extras: Extras) {
    let ContainerSpec {
        name: _,
        image: _,
        env: _,
        entrypoint: _,
        command: _,
        environment_id: _,
        offline: _,
        host_network: _,
        // Names for the whole environment. A project on a Swarm has a network of its own.
        aliases: _,
        mounts: _,
        server_folders: _,
        ports: _,
        memory_mb: _,
        cpu_milli: _,
        labels: _,
        restart: _,
        extras: _,
    } = spec;
    let Extras {
        // `names` gives the services their names.
        links: _,
        parts: _,
        // Only apps have them, and no app runs on a Swarm.
        owners: _,
        health: _,
        tmpfs: _,
        user: _,
        working_dir: _,
        hostname: _,
        shm_bytes: _,
        ulimits: _,
        sysctls: _,
        hosts: _,
        drop_rights: _,
        keep_rights: _,
        init: _,
        tty: _,
        stdin: _,
        read_only: _,
        stop_signal: _,
        stop_seconds: _,
        only_after_failure: _,
        gpus: _,
    } = extras;
}

/// `name:address` is `address name` for a Swarm.
fn host_line(line: &str) -> Option<String> {
    let (name, address) = line.split_once([':', '='])?;
    Some(format!("{} {name}", address.trim_matches(['[', ']'])))
}

/// A folder in memory. Of Docker's options, a Swarm knows the size and the mode.
fn in_memory(target: &str, options: &str) -> Mount {
    let of = |name: &str| options.split(',').find_map(|one| one.strip_prefix(name));
    let size = of("size=").and_then(|text| {
        let text = text.to_ascii_lowercase();
        let digits = text.trim_end_matches(|c: char| !c.is_ascii_digit());
        let shift = match &text[digits.len()..] {
            "" => 0,
            "k" => 10,
            "m" => 20,
            "g" => 30,
            _ => return None,
        };
        digits.parse::<i64>().ok()?.checked_mul(1 << shift)
    });
    let mode = of("mode=").and_then(|mode| i64::from_str_radix(mode, 8).ok());
    Mount {
        target: Some(target.to_owned()),
        typ: Some(MountType::TMPFS),
        tmpfs_options: Some(MountTmpfsOptions { size_bytes: size, mode, options: None }),
        ..Default::default()
    }
}

/// Changes when the containers must be made again.
fn fingerprint(wanted: &Wanted<'_>) -> String {
    let Wanted { made_from, image_id, copies, is_task, node, names, .. } = wanted;
    let names = names.iter().cloned().collect::<Vec<_>>().join(" ");
    let node = node.unwrap_or("any");
    super::hash(&format!("{FORM}\n{made_from}\n{image_id}\n{copies}\n{is_task}\n{node}\n{names}"))
}

#[cfg(test)]
mod tests {
    use podnest_core::{Mount, Port, Secret};

    use super::*;

    const IMAGE: &str = "sha256:5b0da975d434";

    fn app() -> ContainerSpec {
        ContainerSpec {
            name: "svc_1-web".into(),
            image: "podnest-app/svc_1:dep_1-web".into(),
            env: [("KEY".into(), Secret::from("1"))].into(),
            environment_id: "env_1".into(),
            memory_mb: 64,
            restart: true,
            ..Default::default()
        }
    }

    fn made(spec: &ContainerSpec, change: impl FnOnce(&mut Wanted<'_>)) -> Result<ServiceSpec> {
        let mut wanted = Wanted {
            service_id: "svc_1",
            spec,
            made_from: "a",
            image_id: IMAGE,
            image_labels: &HashMap::new(),
            copies: 3,
            is_task: false,
            node: None,
            names: &BTreeSet::from(["web".to_owned()]),
        };
        change(&mut wanted);
        service(&wanted)
    }

    #[test]
    fn no_server_opens_a_port_or_downloads_an_image() {
        let service = made(&app(), |_| ()).unwrap();
        let endpoint = service.endpoint_spec.unwrap();
        assert_eq!((endpoint.mode, endpoint.ports), (Some(EndpointSpecModeEnum::DNSRR), None));
        let container = service.task_template.unwrap().container_spec.unwrap();
        // By its ID, never by a name.
        assert_eq!(container.image.as_deref(), Some(IMAGE));

        for name in ["podnest-app/svc_1:dep_1-web", "busybox", ""] {
            let refused = made(&app(), |wanted| wanted.image_id = name);
            assert_eq!(refused.unwrap_err().code(), "conflict", "{name}");
        }
        let opens = ContainerSpec {
            ports: vec![Port { container: 80, server: 81, ..Port::default() }],
            ..app()
        };
        assert_eq!(made(&opens, |_| ()).unwrap_err().code(), "conflict");
        let extras = Extras {
            gpus: vec!["GPU-18a3e86f-4c0e-cd9f-59c3-55488c4b0c24".into()],
            ..Default::default()
        };
        let card = ContainerSpec { extras, ..app() };
        assert_eq!(made(&card, |_| ()).unwrap_err().code(), "conflict");
        let offline = ContainerSpec { offline: true, ..app() };
        assert_eq!(made(&offline, |_| ()).unwrap_err().code(), "conflict");
        // A right to use folders of the server does not count here.
        let folder = Mount { source: "/srv/files".into(), target: "/x".into(), read_only: true };
        let mut folders = ContainerSpec { server_folders: true, ..app() };
        made(&folders, |_| ()).unwrap();
        folders.mounts = vec![folder];
        assert_eq!(made(&folders, |_| ()).unwrap_err().code(), "forbidden");
    }

    #[test]
    fn it_has_no_more_rights_than_a_container_of_its_own() {
        let task = made(&app(), |_| ()).unwrap().task_template.unwrap();
        let container = task.container_spec.unwrap();
        assert_eq!(container.privileges.unwrap().no_new_privileges, Some(true));
        assert_eq!(container.capability_drop.unwrap(), ["NET_RAW", "MKNOD"]);
        let limits = task.resources.unwrap().limits.unwrap();
        assert_eq!(limits.memory_bytes, Some(64 << 20));
        assert_eq!(limits.pids, Some(MOST_PROCESSES));

        let labels = HashMap::from([("dev.podnest.part".to_owned(), "x".to_owned())]);
        let labels: &'static _ = Box::leak(Box::new(labels));
        let extras = Extras { keep_rights: vec!["SYS_ADMIN".into()], ..Default::default() };
        let strong = ContainerSpec { extras, ..app() };
        assert_eq!(made(&strong, |_| ()).unwrap_err().code(), "invalid");
        assert!(made(&app(), |wanted| wanted.image_labels = labels).is_err());
    }

    #[test]
    fn it_runs_only_on_servers_that_are_ready() {
        let placed = |node: Option<&'static str>| {
            let service = made(&app(), |wanted| wanted.node = node).unwrap();
            let order = service.update_config.unwrap().order.unwrap();
            (service.task_template.unwrap().placement.unwrap().constraints.unwrap(), order)
        };
        let ready = "node.labels.podnest.svc_1==1".to_owned();
        let start_first = ServiceSpecUpdateConfigOrderEnum::START_FIRST;
        assert_eq!(placed(None), (vec![ready.clone()], start_first));
        let own = vec![ready, "node.id==n1".to_owned()];
        assert_eq!(placed(Some("n1")), (own, ServiceSpecUpdateConfigOrderEnum::STOP_FIRST));
    }

    #[test]
    fn a_name_means_one_service() {
        let with = |links: &[(&str, &str)]| ContainerSpec {
            extras: Extras {
                links: links.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect(),
                ..Default::default()
            },
            ..app()
        };
        let (a, b) = (with(&[("s-db", "db"), ("s-db", "sql")]), with(&[("s-db", "db")]));
        let found = names([&a, &b].into_iter()).unwrap();
        assert_eq!(found["s-db"], BTreeSet::from(["db".to_owned(), "sql".to_owned()]));
        let other = with(&[("s-x", "db")]);
        assert_eq!(names([&a, &other].into_iter()).unwrap_err().code(), "conflict");
    }

    #[test]
    fn what_changes_it_changes_its_fingerprint() {
        let of = |change: fn(&mut Wanted<'_>)| {
            made(&app(), change).unwrap().labels.unwrap().remove(MADE_FROM).unwrap()
        };
        let all = [
            of(|_| ()),
            of(|wanted| wanted.copies = 2),
            of(|wanted| wanted.made_from = "b"),
            of(|wanted| wanted.image_id = "sha256:0"),
            of(|wanted| wanted.node = Some("n1")),
            of(|wanted| wanted.is_task = true),
        ];
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), all.len());
        assert_eq!(of(|_| ()), all[0]);
    }

    #[test]
    fn folders_in_memory_and_hosts_are_written_another_way() {
        let options = in_memory("/x", "size=64m,mode=1777,noexec").tmpfs_options.unwrap();
        assert_eq!((options.size_bytes, options.mode), (Some(64 << 20), Some(0o1777)));
        assert_eq!(in_memory("/x", "").tmpfs_options.unwrap().size_bytes, None);
        assert_eq!(host_line("db:10.0.0.1").unwrap(), "10.0.0.1 db");
        assert_eq!(host_line("db=[::1]").unwrap(), "::1 db");
    }
}
