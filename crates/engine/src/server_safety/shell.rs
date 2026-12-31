//! Runs a script as the administrator of a server itself, not in a container.

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use bollard::{
    API_DEFAULT_VERSION, Docker,
    container::LogOutput,
    models::{ContainerCreateBody, HostConfig},
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions,
        LogsOptionsBuilder, RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use podnest_core::{Error, OrInternal, Result, new_id};
use tokio::time::timeout;

use crate::{
    host::ExecOutput,
    servers::{Login, SshHost},
};

/// Has `nsenter`, and is on every server already for the health checks.
const IMAGE: &str = "busybox:1.37";
const DOCKER_TIMEOUT: Duration = Duration::from_secs(60);

pub enum Shell {
    /// The server Podnest runs on.
    Here(Here),
    /// Another one, over SSH.
    There(Arc<SshHost>),
}

/// `engine` has no rights on its own server, only Docker. So a small container steps out of its
/// walls into the server. Only the fixed scripts of this folder run in it.
pub struct Here {
    socket: String,
    /// Whose processes it sees: `host`, or in tests a stand-in server's.
    pid: String,
}

impl Here {
    /// The same Docker as `LocalHost::from_env`.
    pub fn from_env() -> Self {
        let address = std::env::var("DOCKER_HOST").unwrap_or_default();
        let socket = address.strip_prefix("unix://").unwrap_or("/var/run/docker.sock");
        Self { socket: socket.to_owned(), pid: "host".to_owned() }
    }

    /// A container that plays the server.
    #[doc(hidden)]
    pub fn container(name: &str) -> Self {
        Self { pid: format!("container:{name}"), ..Self::from_env() }
    }

    async fn run(&self, script: &str) -> Result<ExecOutput> {
        let timeout = DOCKER_TIMEOUT.as_secs();
        let docker = Docker::connect_with_unix(&self.socket, timeout, API_DEFAULT_VERSION);
        let docker = docker.internal()?.negotiate_version().await.internal()?;
        if docker.inspect_image(IMAGE, None::<InspectImageOptions>).await.is_err() {
            let options = CreateImageOptionsBuilder::default().from_image(IMAGE).build();
            let pull = docker.create_image(Some(options), None, None);
            pull.try_collect::<Vec<_>>().await.internal()?;
        }
        // PID 1 is the server's first program, and it lives in all of the server's own spaces.
        let enter = ["nsenter", "-t", "1", "-m", "-u", "-i", "-n", "-p", "--", "sh", "-c", script];
        let body = ContainerCreateBody {
            image: Some(IMAGE.into()),
            cmd: Some(enter.map(str::to_owned).to_vec()),
            labels: Some(HashMap::from([("dev.podnest.part".into(), "server-safety".into())])),
            host_config: Some(HostConfig {
                pid_mode: Some(self.pid.clone()),
                network_mode: Some("none".into()),
                privileged: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let helper = Helper { docker, name: new_id("podnest-server-safety") };
        let options = CreateContainerOptionsBuilder::default().name(&helper.name).build();
        helper.docker.create_container(Some(options), body).await.internal()?;
        helper.docker.start_container(&helper.name, None).await.internal()?;

        let options = LogsOptionsBuilder::default().follow(true).stdout(true).stderr(true).build();
        let mut output = helper.docker.logs(&helper.name, Some(options));
        let mut result = ExecOutput::default();
        while let Some(part) = output.try_next().await.internal()? {
            match part {
                LogOutput::StdErr { message } => result.err.extend_from_slice(&message),
                part => result.out.extend_from_slice(&part.into_bytes()),
            }
        }
        let ended = helper.docker.inspect_container(&helper.name, None).await.internal()?.state;
        result.exit_code = ended.and_then(|state| state.exit_code).context("it was cut off")?;
        Ok(result)
    }
}

/// Removes the container, also when nobody waits for it any more.
struct Helper {
    docker: Docker,
    name: String,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let (docker, name) = (self.docker.clone(), std::mem::take(&mut self.name));
        tokio::spawn(async move {
            let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
            docker.remove_container(&name, Some(options)).await.ok();
        });
    }
}

impl Shell {
    /// What the script printed. It must end well.
    pub async fn run(&self, script: &str, limit: Duration) -> Result<String> {
        let output = match self {
            Self::Here(here) => timeout(limit, here.run(script))
                .await
                .map_err(|_| Error::from(anyhow!("no answer in {} seconds", limit.as_secs())))?,
            Self::There(host) => host.run_as_admin("exec sh -s", script.as_bytes(), limit).await,
        }?;
        if output.exit_code != 0 {
            let said = String::from_utf8_lossy(&output.err).trim().to_owned();
            return Err(anyhow!("a script ended with {}: {said}", output.exit_code).into());
        }
        Ok(String::from_utf8_lossy(&output.out).into_owned())
    }

    pub fn login(&self) -> Option<&Login> {
        match self {
            Self::Here(_) => None,
            Self::There(host) => Some(host.login()),
        }
    }
}
