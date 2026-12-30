//! A small container in the network of an app. It sees what the app listens on, and can ask it for
//! a page the way Caddy does.

use std::collections::HashMap;

use anyhow::Context;
use bollard::{
    Docker,
    container::LogOutput,
    models::{ContainerCreateBody, HostConfig},
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions,
        LogsOptionsBuilder, RemoveContainerOptionsBuilder,
    },
};
use futures_util::{StreamExt, TryStreamExt};
use podnest_core::{OrInternal, Result};

use super::ExecOutput;

const IMAGE: &str = "busybox:1.37";
const MB: i64 = 1024 * 1024;

/// `name` is the name of the app's container.
pub async fn run(docker: &Docker, id: &str, name: &str, command: &[String]) -> Result<ExecOutput> {
    if docker.inspect_image(IMAGE, None::<InspectImageOptions>).await.is_err() {
        let options = CreateImageOptionsBuilder::default().from_image(IMAGE).build();
        let mut pull = docker.create_image(Some(options), None, None);
        while let Some(step) = pull.next().await {
            step.with_context(|| format!("could not download {IMAGE}"))?;
        }
    }
    let beside = Beside { docker: docker.clone(), name: format!("podnest-beside-{name}") };
    // Left behind by a crash.
    remove(docker, &beside.name).await;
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
    let options = CreateContainerOptionsBuilder::default().name(&beside.name).build();
    docker.create_container(Some(options), body).await.internal()?;
    docker.start_container(&beside.name, None).await.internal()?;

    let options = LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).build();
    let mut output = docker.logs(&beside.name, Some(options));
    let mut result = ExecOutput::default();
    while let Some(part) = output.try_next().await.internal()? {
        match part {
            LogOutput::StdErr { message } => result.err.extend_from_slice(&message),
            part => result.out.extend_from_slice(&part.into_bytes()),
        }
    }
    let ended = docker.inspect_container(&beside.name, None).await.internal()?.state;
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
