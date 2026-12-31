//! A small container in the network of an app. It sees what the app listens on, and can ask it for
//! a page the way Caddy does.

use std::collections::HashMap;

use anyhow::Context;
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
const MB: i64 = 1024 * 1024;

/// Needs `IMAGE`. `name` is the name of the app's container.
pub async fn run(docker: &Docker, id: &str, name: &str, command: &[String]) -> Result<ExecOutput> {
    let start = format!("podnest-beside-{name}-");
    // Left behind by a crash.
    let mine = HashMap::from([("name", vec![start.as_str()])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&mine).build();
    for old in docker.list_containers(Some(options)).await.internal()? {
        remove(docker, old.id.as_deref().unwrap_or_default()).await;
    }
    // A new name each time, because the last one may only be removed in a moment.
    let beside = Beside { docker: docker.clone(), name: new_id(&start) };
    let result = ask(docker, id, &beside.name, command).await;
    // Not left to `drop`: on another server, the connection may end before that is done.
    remove(docker, &beside.name).await;
    result
}

async fn ask(docker: &Docker, id: &str, name: &str, command: &[String]) -> Result<ExecOutput> {
    let body = ContainerCreateBody {
        image: Some(IMAGE.into()),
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
    let options = CreateContainerOptionsBuilder::default().name(name).build();
    docker.create_container(Some(options), body).await.internal()?;
    docker.start_container(name, None).await.internal()?;

    let options = LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).build();
    let mut output = docker.logs(name, Some(options));
    let mut result = ExecOutput::default();
    while let Some(part) = output.try_next().await.internal()? {
        match part {
            LogOutput::StdErr { message } => result.err.extend_from_slice(&message),
            part => result.out.extend_from_slice(&part.into_bytes()),
        }
    }
    let ended = docker.inspect_container(name, None).await.internal()?.state;
    result.exit_code = ended.and_then(|state| state.exit_code).context("it was cut off")?;
    Ok(result)
}

/// Removes the container, also when nobody waits for it any more.
struct Beside {
    docker: Docker,
    name: String,
}

impl Drop for Beside {
    fn drop(&mut self) {
        let (docker, name) = (self.docker.clone(), std::mem::take(&mut self.name));
        tokio::spawn(async move { remove(&docker, &name).await });
    }
}

async fn remove(docker: &Docker, name: &str) {
    let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
    // Mostly it is not there, and if it stays, it does nothing.
    docker.remove_container(name, Some(options)).await.ok();
}
