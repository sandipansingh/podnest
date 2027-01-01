//! A program in a container of its own that may read the files of an app's image. It gets no Docker,
//! no rights over the server and, unless it asks, no network.

use std::{collections::HashMap, time::Duration};

use anyhow::anyhow;
use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig, Mount, MountType},
};
use podnest_core::{Error, Result};
use tokio::time::{sleep, timeout};

use super::{
    ExecOutput,
    beside::{Helper, remove, run_to_end},
};
use crate::network::{BUILDS, ensure_builds};

/// Where the program finds the files of the app.
pub const FILES: &str = "/files";
/// Where it finds its volume.
pub const KEPT: &str = "/kept";
/// Marks the volume as Podnest's own, where others have the ID of an environment.
pub const OWNER: &str = "podnest";
/// Starts a command that writes much to `KEPT`, and lets it write only as fast as the disk takes it.
///
/// What waits for the disk counts as memory of the container. A download is often faster than the
/// disk, and some servers do not slow it down: they end it as soon as it reaches its limit. So the
/// command may write for a twentieth of a second, and is then stopped until all of it is on the disk.
/// Only its own files, not the whole disk, or it would wait for what a busy database next to it
/// writes. With longer turns, a fast network left half of the scanner's 512 MB waiting.
pub const AS_FAST_AS_THE_DISK: [&str; 4] = [
    "/bin/sh",
    "-c",
    r#""$@" &
program=$!
while sleep 0.05 && kill -STOP $program 2>/dev/null; do
  find /kept -type f -exec sync {} +
  kill -CONT $program
done
wait $program"#,
    "sh",
];
const PART: &str = "dev.podnest.part";
const ONE_CPU: i64 = 1_000_000_000;
const MB: i64 = 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Apart {
    /// Of the container. One that still has this name is removed first.
    pub name: String,
    /// The image with the program. It must already be on the server.
    pub image: String,
    /// What starts the command. Empty means what the image says.
    pub start: Vec<String>,
    pub command: Vec<String>,
    /// Keeps what a later run needs, at `KEPT`. It is made if it is missing.
    pub volume: String,
    /// The program can read these at `FILES`, and cannot change them. It has no network then.
    pub files: Option<Files>,
    pub memory_mb: u32,
    /// It is ended after this time.
    pub limit: Duration,
}

/// The files of an image. What an app wrote since it started is never in there.
#[derive(Clone, Debug)]
pub enum Files {
    /// The image that a container runs from.
    OfContainer(String),
    /// By its name on the server. Only for names from Podnest's own database, never for one that a
    /// person typed.
    OfImage(String),
}

/// Whether a container with these labels is one that this file made.
pub fn is_apart(labels: Option<&HashMap<String, String>>) -> bool {
    labels.and_then(|labels| labels.get(PART)).is_some_and(|part| part == "apart")
}

/// `files` is the ID or the name of an image.
pub async fn run(docker: &Docker, apart: &Apart, files: Option<String>) -> Result<ExecOutput> {
    let version = docker.client_version();
    if files.is_some() && (version.major_version, version.minor_version) < (1, 48) {
        return Err(Error::conflict("This needs Docker 28 or newer. Update Docker on the server."));
    }
    if files.is_none() {
        // Of all networks with internet, only Podnest's own are covered by its firewall.
        ensure_builds(docker).await?;
    }
    // Left behind by a crash, or by one that was stopped a moment ago.
    forget(docker, &apart.name).await?;
    let reads = files.is_some();
    let mount = |typ, source, target: &str, read_only| Mount {
        typ: Some(typ),
        source: Some(source),
        target: Some(target.into()),
        read_only: Some(read_only),
        ..Default::default()
    };
    // An image is always read-only, and Docker takes no word about it.
    let files =
        files.map(|id| Mount { read_only: None, ..mount(MountType::IMAGE, id, FILES, true) });
    let kept = mount(MountType::VOLUME, apart.volume.clone(), KEPT, reads);
    let memory = Some(i64::from(apart.memory_mb) * MB);
    let body = ContainerCreateBody {
        image: Some(apart.image.clone()),
        entrypoint: Some(apart.start.clone()).filter(|start| !start.is_empty()),
        cmd: Some(apart.command.clone()),
        // A download does not fit in /tmp, which is memory.
        env: (!reads).then(|| vec![format!("TMPDIR={KEPT}")]),
        labels: Some(HashMap::from([(PART.into(), "apart".into())])),
        host_config: Some(HostConfig {
            network_mode: Some(if reads { "none" } else { BUILDS }.into()),
            mounts: Some(files.into_iter().chain([kept]).collect()),
            tmpfs: Some(HashMap::from([("/tmp".into(), "size=64m".into())])),
            readonly_rootfs: Some(true),
            memory,
            memory_swap: memory,
            pids_limit: Some(256),
            nano_cpus: Some(ONE_CPU),
            cap_drop: Some(vec!["ALL".into()]),
            // To read what belongs to other users of the image. Never DAC_READ_SEARCH: that also
            // opens files of the server that are not mounted.
            cap_add: reads.then(|| vec!["DAC_OVERRIDE".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let helper = Helper::new(docker, apart.name.clone());
    let result = timeout(apart.limit, run_to_end(&helper, body)).await.unwrap_or_else(|_| {
        let seconds = apart.limit.as_secs();
        Err(Error::conflict(format!("It did not end in {seconds} seconds, so it was stopped.")))
    });
    // Its volume can be removed only afterwards.
    helper.end().await;
    result
}

/// Docker answers before a container is gone if somebody else is removing it already.
pub(super) async fn forget(docker: &Docker, name: &str) -> Result<()> {
    for _ in 0..100 {
        remove(docker, name).await;
        if docker.inspect_container(name, None).await.is_err() {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(anyhow!("{name} cannot be removed").into())
}
