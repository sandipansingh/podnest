//! A small container in the network of an app. It sees what the app listens on, and can ask it for
//! a page the way Caddy does.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker,
    container::LogOutput,
    models::{ContainerCreateBody, HostConfig},
    query_parameters::{
        CreateContainerOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
        RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use podnest_core::{OrInternal, Result, new_id};

use super::ExecOutput;

pub const IMAGE: &str = "busybox:1.37";
/// The `wget` of `IMAGE` knows only old kinds of HTTPS. Every server has this one already.
pub(crate) use crate::servers::CADDY_IMAGE as WITH_HTTPS;
const MB: i64 = 1024 * 1024;
/// All output is kept in memory.
const MOST_OUTPUT: usize = 64 * 1024 * 1024;

/// The names of those that run now. Several parts of Podnest may ask the same app at once.
static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn running() -> MutexGuard<'static, HashSet<String>> {
    RUNNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Runs(String);

impl Runs {
    fn new(name: &str) -> Self {
        running().insert(name.to_owned());
        Self(name.to_owned())
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        running().remove(&self.0);
    }
}

/// Needs `image`. `name` is the name of the app's container.
pub async fn run(
    docker: &Docker,
    image: &str,
    id: &str,
    name: &str,
    command: &[String],
) -> Result<ExecOutput> {
    let start = format!("podnest-beside-{name}-");
    // Left behind by a crash. With the start of the ID, or `dep_1` would find those of `dep_1-2`.
    let mine = HashMap::from([("name", vec![format!("{start}_")])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&mine).build();
    for old in docker.list_containers(Some(options)).await.internal()? {
        let names = old.names.unwrap_or_default();
        if !names.iter().any(|name| running().contains(name.trim_start_matches('/'))) {
            remove(docker, old.id.as_deref().unwrap_or_default()).await;
        }
    }
    // A new name each time, because the last one may only be removed in a moment.
    let body = ContainerCreateBody {
        image: Some(image.into()),
        cmd: Some(command.to_vec()),
        user: Some("65534:65534".into()),
        labels: Some(HashMap::from([("dev.podnest.part".into(), "beside".into())])),
        host_config: Some(HostConfig {
            network_mode: Some(format!("container:{id}")),
            readonly_rootfs: Some(true),
            memory: Some(32 * MB),
            memory_swap: Some(32 * MB),
            pids_limit: Some(32),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let helper = Helper::new(docker, new_id(&start));
    let _runs = Runs::new(&helper.name);
    let result = run_to_end(&helper, body).await;
    // Not left to `drop`: on another server, the connection may end before that is done.
    helper.end().await;
    result
}

/// Starts a container and waits until it ends.
pub async fn run_to_end(helper: &Helper, body: ContainerCreateBody) -> Result<ExecOutput> {
    let docker = &helper.docker;
    let options = CreateContainerOptionsBuilder::default().name(&helper.name).build();
    // In a task of its own, so that it comes to its end when nobody waits for it any more.
    let making = helper.making.clone().lock_owned().await;
    let to = docker.clone();
    let made = tokio::spawn(async move {
        let _making = making;
        to.create_container(Some(options), body).await
    });
    made.await.internal()?.internal()?;
    docker.start_container(&helper.name, None).await.internal()?;

    let options = LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).build();
    let mut output = docker.logs(&helper.name, Some(options));
    let mut result = ExecOutput::default();
    while let Some(part) = output.try_next().await.internal()? {
        match part {
            LogOutput::StdErr { message } => result.err.extend_from_slice(&message),
            part => result.out.extend_from_slice(&part.into_bytes()),
        }
        if result.out.len() + result.err.len() > MOST_OUTPUT {
            return Err(anyhow!("{} wrote more than Podnest can keep", helper.name).into());
        }
    }
    let ended = docker.inspect_container(&helper.name, None).await.internal()?.state;
    result.exit_code = ended.and_then(|state| state.exit_code).context("it was cut off")?;
    Ok(result)
}

/// Removes the container, also when nobody waits for it any more.
pub struct Helper {
    docker: Docker,
    name: String,
    /// Held while Docker makes the container. One that is removed too early would stay.
    making: Arc<tokio::sync::Mutex<()>>,
}

impl Helper {
    pub fn new(docker: &Docker, name: String) -> Self {
        Self { docker: docker.clone(), name, making: Arc::default() }
    }

    /// Removes it now, for those who need what it used.
    pub async fn end(mut self) {
        // Taken only at the end: if nobody waits for this any more, `drop` still removes it.
        drop(self.making.lock().await);
        remove(&self.docker, &self.name).await;
        self.name.clear();
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let (docker, name) = (self.docker.clone(), std::mem::take(&mut self.name));
        let making = self.making.clone();
        if !name.is_empty() {
            tokio::spawn(async move {
                drop(making.lock().await);
                remove(&docker, &name).await;
            });
        }
    }
}

pub async fn remove(docker: &Docker, name: &str) {
    let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
    // Mostly it is not there, and if it stays, it does nothing.
    docker.remove_container(name, Some(options)).await.ok();
}
