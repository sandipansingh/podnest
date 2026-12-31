//! What a sandbox may do: nearly nothing.
//!
//! No rights, no folders of the server, no volumes, no env vars. It can write only in memory, which
//! counts as its own. Without internet it has no network at all. With internet it has a network of
//! its own, behind the firewall of the server.

use std::{collections::HashMap, net::Ipv4Addr, time::Duration};

use bollard::{
    Docker,
    container::LogOutput,
    errors::Error as DockerError,
    models::{
        ContainerCreateBody, HealthConfig, HostConfig, HostConfigCgroupnsModeEnum,
        HostConfigLogConfig, ResourcesUlimits,
    },
    query_parameters::{
        AttachContainerOptionsBuilder, CreateContainerOptionsBuilder, InspectImageOptions,
        RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use podnest_actions::areas::sandboxes::FOLDER;
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{environments, sandboxes},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::timeout;

use super::{SANDBOX, docker_error, is_missing, name_of};
use crate::{
    Engine,
    deploy::source::take_owners_image,
    host::{HELPER_IMAGE, Host, MANAGED, runtime},
    network::{self, Reach},
};

const MB: i64 = 1024 * 1024;
/// Docker calls gVisor by this name when it was installed as its guide says.
const GVISOR: &str = "runsc";
/// Images are kept under names that nobody can type for an app.
pub const IMAGES: &str = "podnest-app/sandbox-";
/// An image is downloaded again after this time, for its security fixes.
const FRESH: Duration = Duration::from_secs(24 * 3600);
/// One processor core, and only what others leave over when the server is busy.
const CPU: i64 = 1_000_000_000;
const CPU_SHARES: i64 = 128;
const PROCESSES: i64 = 128;
const FILES: i64 = 20_000;
/// The first process. It ends the sandbox when its time is over, also when Podnest is not there. The
/// code runs as another user, so it cannot stop this. `wait` also clears up processes that ended.
const KEEP: &str = r#"sleep "$1" & wait"#;
const KEEPER: &str = "65533:65533";
/// Podnest ends it a little earlier, and can then say why.
const LATER: i64 = 30;
/// The ends of the names of its helpers.
const PROBER: &str = "-probe";
const HOLDER: &str = "-net";
const PROBE: Duration = Duration::from_secs(30);
const MOST_TRIES: usize = 64;

/// The user of the code. Each sandbox has its own, because Linux counts some limits by user.
pub fn user(id: &str) -> String {
    let hash = Sha256::digest(id);
    let number = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    let number = 1_000_000 + number % 1_000_000_000;
    format!("{number}:{number}")
}

fn labels(id: &str) -> HashMap<String, String> {
    HashMap::from([
        (MANAGED.to_owned(), "true".to_owned()),
        ("dev.podnest.part".to_owned(), "sandbox".to_owned()),
        (SANDBOX.to_owned(), id.to_owned()),
    ])
}

/// What starts the containers.
pub struct Runtimes {
    pub gvisor: bool,
    /// For containers without gVisor, by the same rule as for apps.
    plain: Option<String>,
}

impl Runtimes {
    pub async fn of(docker: &Docker) -> Result<Self> {
        let info = docker.info().await.map_err(docker_error)?;
        Ok(Self {
            gvisor: info.runtimes.is_some_and(|runtimes| runtimes.contains_key(GVISOR)),
            plain: runtime(info.default_runtime.as_deref()),
        })
    }

    fn of_sandbox(&self) -> Option<String> {
        if self.gvisor { Some(GVISOR.to_owned()) } else { self.plain.clone() }
    }
}

pub fn image_name(image: &str) -> String {
    let hash = Sha256::digest(image);
    let short: String = hash[..12].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{IMAGES}{short}:ready")
}

/// Downloads the image if it is missing or old, and returns the name to start it by.
pub async fn take_image(
    engine: &Engine,
    host: &dyn Host,
    docker: &Docker,
    image: &str,
) -> Result<String> {
    let name = image_name(image);
    let old = match docker.inspect_image(&name, None::<InspectImageOptions>).await {
        Ok(found) => Some(found),
        Err(error) if is_missing(&error) => None,
        Err(error) => return Err(docker_error(error)),
    };
    let tagged = old.as_ref().and_then(|old| old.metadata.as_ref()?.last_tag_time.as_deref());
    let tagged = tagged.and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok());
    // The clock of the computer, because Docker uses that too.
    let fresh = tagged.is_some_and(|at| OffsetDateTime::now_utc() - at < FRESH);
    if !fresh {
        match take_owners_image(engine, host, image, &name).await {
            Ok(_) => {}
            Err(error) if old.is_some() => {
                tracing::warn!("the image {image} for sandboxes could not be renewed: {error}");
            }
            Err(error) => return Err(error),
        }
    }
    let found = docker.inspect_image(&name, None::<InspectImageOptions>).await;
    let found = found.map_err(docker_error)?;
    // Without a name, the one from before would stay on the disk. One that is in use stays for now.
    if let Some(old) = old.and_then(|old| old.id).filter(|old| Some(old) != found.id.as_ref()) {
        host.remove_image(&old).await.ok();
    }
    let config = found.config.unwrap_or_default();
    if config.volumes.is_some_and(|volumes| !volumes.is_empty()) {
        // Docker would make them on the disk of the server, without a limit.
        let message = format!("The image {image} asks for volumes, so sandboxes cannot use it.");
        return Err(Error::conflict(message));
    }
    let mut labels = config.labels.into_iter().flatten();
    if labels.any(|(name, _)| name.starts_with("dev.podnest.")) {
        let message = format!("The image {image} has labels that only Podnest may use.");
        return Err(Error::conflict(message));
    }
    Ok(name)
}

/// Makes a network that reaches the internet and nothing else, and returns its range.
pub async fn make_network(engine: &Engine, docker: &Docker, id: &str) -> Result<String> {
    let mut in_use = Vec::new();
    for _ in 0..MOST_TRIES {
        let subnet = take_range(engine, id, &in_use).await?;
        let network = network::request(&name_of(id), &subnet, labels(id))?;
        match docker.create_network(network).await {
            Ok(_) => return Ok(subnet),
            // Something else on this server uses it.
            Err(error) if error.to_string().contains("overlaps") => in_use.push(subnet),
            Err(error) => return Err(docker_error(error)),
        }
    }
    Err(Error::conflict("This server has no free address range for the sandbox."))
}

async fn take_range(engine: &Engine, id: &str, in_use: &[String]) -> Result<String> {
    let tx = engine.cx.db.begin_write().await?;
    let environments = environments::Entity::find()
        .filter(environments::Column::NetworkSubnet.is_not_null())
        .all(&*tx)
        .await?;
    let others = sandboxes::Entity::find()
        .filter(sandboxes::Column::NetworkSubnet.is_not_null())
        .filter(sandboxes::Column::Id.ne(id))
        .all(&*tx)
        .await?;
    let taken = environments.into_iter().filter_map(|row| row.network_subnet);
    let taken = taken.chain(others.into_iter().filter_map(|row| row.network_subnet));
    let taken: Vec<_> = taken.chain(in_use.iter().cloned()).collect();
    // Never the private network, also not for the first team.
    let subnet = network::next_subnet(&taken, Reach::Internet)?;
    let row = sandboxes::ActiveModel {
        id: Set(id.to_owned()),
        network_subnet: Set(Some(subnet.clone())),
        ..Default::default()
    };
    row.update(&*tx).await?;
    tx.commit().await?;
    Ok(subnet)
}

/// A container of ours in the network of a sandbox, with nearly as few rights.
fn helper(
    runtimes: &Runtimes,
    id: &str,
    script: &str,
    user: &str,
    read_only: bool,
) -> ContainerCreateBody {
    ContainerCreateBody {
        image: Some(HELPER_IMAGE.into()),
        cmd: Some(vec!["sh".into(), "-c".into(), script.to_owned()]),
        user: Some(user.to_owned()),
        labels: Some(labels(id)),
        host_config: Some(HostConfig {
            runtime: runtimes.plain.clone(),
            network_mode: Some(name_of(id)),
            readonly_rootfs: Some(read_only),
            memory: Some(32 * MB),
            memory_swap: Some(32 * MB),
            pids_limit: Some(32),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            log_config: Some(no_log()),
            auto_remove: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// In a network of its own, a container asks Docker for the names of the internet. gVisor cannot
/// reach that. So this one holds the network, says who else to ask, and the sandbox joins it. Only
/// Podnest's own script runs in here.
pub async fn hold_network(
    docker: &Docker,
    runtimes: &Runtimes,
    row: &sandboxes::Model,
) -> Result<()> {
    let script = format!(
        r#"found=$(grep ExtServers /etc/resolv.conf | tr -d '[]' | tr ' ' '\n' | grep -E '^[0-9.]+$')
for server in ${{found:-1.1.1.1 8.8.8.8}}; do echo "nameserver $server"; done > /tmp/names
cat /tmp/names > /etc/resolv.conf; exec sleep {}"#,
        row.minutes * 60 + LATER
    );
    let name = format!("{}{HOLDER}", name_of(&row.id));
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    // Root, because this file belongs to it.
    let body = helper(runtimes, &row.id, &script, "0:0", false);
    docker.create_container(Some(options), body).await.map_err(docker_error)?;
    docker.start_container(&name, None).await.map_err(docker_error)?;
    Ok(())
}

/// Refuses unless the firewall of the server is really there. Nothing listens on port 9 of the
/// server, so without the firewall it answers at once that it refuses. With it, there is no answer.
pub async fn check_firewall(
    docker: &Docker,
    runtimes: &Runtimes,
    id: &str,
    subnet: &str,
) -> Result<()> {
    let server = server_address(subnet)?;
    let name = format!("{}{PROBER}", name_of(id));
    let ask = format!("wget -T 2 -O- http://{server}:9/ 2>&1");
    let body = helper(runtimes, id, &ask, "65534:65534", true);
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    docker.create_container(Some(options), body).await.map_err(docker_error)?;
    let ask = async {
        let options =
            AttachContainerOptionsBuilder::default().stream(true).stdout(true).stderr(true).build();
        let mut output = docker.attach_container(&name, Some(options)).await?.output;
        docker.start_container(&name, None).await?;
        let mut said = Vec::new();
        while let Some(part) = output.try_next().await? {
            said.extend_from_slice(&LogOutput::into_bytes(part));
        }
        Ok(String::from_utf8_lossy(&said).into_owned())
    };
    let said = timeout(PROBE, ask).await;
    remove_container(docker, &name).await?;
    let said = said.map_err(|_| Error::conflict("The network of the sandbox does not answer."))?;
    let said = said.map_err(docker_error)?;
    if said.contains("timed out") && !said.contains("refused") {
        return Ok(());
    }
    tracing::warn!("no internet for the sandbox {id}, because the server answered it: {said}");
    Err(Error::conflict(
        "Podnest's firewall is not active on this server, so a sandbox with internet could reach \
         the server itself. Run \"podnest-firewall\" there, or make a sandbox without internet.",
    ))
}

/// Docker gives the server the first address of a network.
fn server_address(subnet: &str) -> Result<Ipv4Addr> {
    let first = subnet.split('/').next().and_then(|first| first.parse::<Ipv4Addr>().ok());
    let first = first.ok_or_else(|| Error::invalid("subnet", "This is not an address range."))?;
    Ok(Ipv4Addr::from(u32::from(first) + 1))
}

fn no_log() -> HostConfigLogConfig {
    HostConfigLogConfig { typ: Some("none".into()), config: None }
}

fn body(row: &sandboxes::Model, image: &str, runtimes: &Runtimes) -> ContainerCreateBody {
    let user = user(&row.id);
    let held = runtimes.gvisor && row.internet;
    let own = user.split(':').next().unwrap_or_default();
    let folder = |megabytes: i64| {
        // `exec`, because people install programs here.
        format!(
            "rw,exec,nosuid,nodev,size={megabytes}m,nr_inodes={FILES},mode=0700,uid={own},gid={own}"
        )
    };
    let limit = |name: &str, most: i64| ResourcesUlimits {
        name: Some(name.into()),
        soft: Some(most),
        hard: Some(most),
    };
    ContainerCreateBody {
        image: Some(image.to_owned()),
        entrypoint: Some(
            ["/bin/sh", "-c", KEEP, "podnest", &(row.minutes * 60 + LATER).to_string()]
                .map(str::to_owned)
                .into(),
        ),
        // Otherwise the image's own would be added.
        cmd: Some(Vec::new()),
        user: Some(KEEPER.into()),
        working_dir: Some(FOLDER.into()),
        // One that shares a network has the name of the other.
        hostname: (!held).then(|| "sandbox".to_owned()),
        labels: Some(labels(&row.id)),
        // The image must not start anything by itself.
        healthcheck: Some(HealthConfig { test: Some(vec!["NONE".into()]), ..Default::default() }),
        host_config: Some(HostConfig {
            runtime: runtimes.of_sandbox(),
            network_mode: Some(match (row.internet, held) {
                (false, _) => "none".to_owned(),
                (true, false) => name_of(&row.id),
                (true, true) => format!("container:{}{HOLDER}", name_of(&row.id)),
            }),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            privileged: Some(false),
            ipc_mode: Some("private".into()),
            cgroupns_mode: Some(HostConfigCgroupnsModeEnum::PRIVATE),
            readonly_rootfs: Some(true),
            tmpfs: Some(HashMap::from([
                (FOLDER.to_owned(), folder(row.memory_mb / 2)),
                ("/tmp".to_owned(), folder(row.memory_mb / 4)),
            ])),
            shm_size: Some(16 * MB),
            memory: Some(row.memory_mb * MB),
            // No swap on top.
            memory_swap: Some(row.memory_mb * MB),
            // The server ends a sandbox before anything else when its memory runs out.
            oom_score_adj: Some(1000),
            nano_cpus: Some(CPU),
            cpu_shares: Some(CPU_SHARES),
            pids_limit: Some(PROCESSES),
            ulimits: Some(vec![limit("nofile", 1024), limit("core", 0)]),
            log_config: Some(no_log()),
            auto_remove: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub async fn start(
    docker: &Docker,
    row: &sandboxes::Model,
    image: &str,
    runtimes: &Runtimes,
) -> Result<()> {
    let name = name_of(&row.id);
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    let body = body(row, image, runtimes);
    docker.create_container(Some(options), body).await.map_err(docker_error)?;
    match docker.start_container(&name, None).await {
        Ok(_) => Ok(()),
        // Docker says it like this when the image has no shell.
        Err(error) if error.to_string().contains("/bin/sh") => Err(Error::conflict(format!(
            "The image {} has no /bin/sh, so sandboxes cannot use it.",
            row.image
        ))),
        Err(error) => Err(docker_error(error)),
    }
}

/// Removes the containers and the network. Fine if they are gone.
pub async fn remove(docker: &Docker, id: &str) -> Result<()> {
    let name = name_of(id);
    for helper in ["", PROBER, HOLDER] {
        remove_container(docker, &format!("{name}{helper}")).await?;
    }
    match docker.remove_network(&name).await {
        Err(error) if !is_missing(&error) => Err(docker_error(error)),
        _ => Ok(()),
    }
}

async fn remove_container(docker: &Docker, name: &str) -> Result<()> {
    let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
    match docker.remove_container(name, Some(options)).await {
        Err(error) if is_missing(&error) => Ok(()),
        // Docker removes it already, because it ended.
        Err(DockerError::DockerResponseServerError { status_code: 409, .. }) => {
            for _ in 0..50 {
                match docker.inspect_container(name, None).await {
                    Err(error) if is_missing(&error) => return Ok(()),
                    _ => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
            Err(Error::conflict("Docker could not remove a sandbox yet."))
        }
        Err(error) => Err(docker_error(error)),
        Ok(()) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sandbox_has_its_own_user_that_is_nobody_else() {
        let (one, two) = (user("sbx_1"), user("sbx_2"));
        assert_ne!(one, two);
        for user in [one, two] {
            let (user, group) = user.split_once(':').unwrap();
            assert_eq!(user, group);
            assert!(user.parse::<u32>().unwrap() >= 1_000_000);
        }
    }

    #[test]
    fn a_runtime_that_hands_out_graphics_cards_is_never_used() {
        let row = sandboxes::Model {
            id: "sbx_1".into(),
            team_id: "team_1".into(),
            server_id: "srv_local".into(),
            image: "alpine:3.22".into(),
            internet: true,
            memory_mb: 512,
            minutes: 15,
            state: podnest_db::kinds::SandboxState::Waiting,
            isolation: None,
            network_subnet: None,
            created_at: 0,
            started_at: None,
            ends_at: None,
            ended_at: None,
            message: None,
        };
        let used = |body: ContainerCreateBody| body.host_config.unwrap().runtime;
        for (gvisor, wanted) in [(false, "runc"), (true, GVISOR)] {
            let runtimes = Runtimes { gvisor, plain: runtime(Some("nvidia")) };
            assert_eq!(used(body(&row, "image", &runtimes)).as_deref(), Some(wanted));
            assert_eq!(used(helper(&runtimes, "sbx_1", "", "1:1", true)).as_deref(), Some("runc"));
        }
    }

    #[test]
    fn the_server_has_the_first_address() {
        assert_eq!(server_address("10.211.0.64/26").unwrap().to_string(), "10.211.0.65");
    }
}
