//! A command on the server itself, outside of every container.
//!
//! `engine` runs in a container, so it starts a small one that steps into the server's first
//! process and becomes a part of the server. That gives the command full control. Only the owner
//! of the install may ask for one, which `podnest_actions::areas::crons` checks.

use std::collections::HashMap;

use bollard::{
    Docker,
    container::AttachContainerResults,
    models::{ContainerCreateBody, HostConfig, HostConfigLogConfig},
    query_parameters::{
        AttachContainerOptionsBuilder, CreateContainerOptionsBuilder, RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use podnest_core::{OrInternal, Result, new_id};
use tokio_util::io::StreamReader;

use super::BoxRead;

/// Its `nsenter` is used, because a small server may not have one.
pub use super::beside::IMAGE;

/// Needs `IMAGE`. `first` is the process to step into.
pub async fn run(docker: &Docker, first: u32, command: &[String]) -> Result<BoxRead> {
    let first = first.to_string();
    let enter = ["nsenter", "-t", &first, "-m", "-u", "-i", "-n", "-p", "--"];
    let name = new_id("podnest-on-server");
    let body = ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(enter.into_iter().map(str::to_owned).chain(command.iter().cloned()).collect()),
        labels: Some(HashMap::from([("dev.podnest.part".into(), "on-server".into())])),
        host_config: Some(HostConfig {
            pid_mode: Some("host".into()),
            privileged: Some(true),
            network_mode: Some("none".into()),
            // Docker must not keep a copy of what it writes.
            log_config: Some(HostConfigLogConfig { typ: Some("none".into()), config: None }),
            auto_remove: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    };
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    docker.create_container(Some(options), body).await.internal()?;
    let started = async {
        // Before the start, so that nothing is lost.
        let options =
            AttachContainerOptionsBuilder::default().stream(true).stdout(true).stderr(true).build();
        let AttachContainerResults { output, .. } =
            docker.attach_container(&name, Some(options)).await.internal()?;
        docker.start_container(&name, None).await.internal()?;
        Ok(output)
    }
    .await;
    match started {
        Ok(output) => {
            let bytes = output.map_ok(|part| part.into_bytes()).map_err(std::io::Error::other);
            Ok(Box::pin(StreamReader::new(bytes)))
        }
        Err(error) => {
            let options = RemoveContainerOptionsBuilder::default().force(true).build();
            docker.remove_container(&name, Some(options)).await.ok();
            Err(error)
        }
    }
}
