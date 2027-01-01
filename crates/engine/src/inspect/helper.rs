//! A small container that sees one volume and nothing else. All work on files is done in it, so
//! that a link in a volume, or an app that swaps a folder for a link at the right moment, leads
//! at most to the files of busybox. It has no network and no access to the app.

use std::{collections::HashMap, time::Duration};

use anyhow::anyhow;
use bollard::{
    Docker,
    container::LogOutput,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
    models::{ContainerCreateBody, HostConfig, Mount, MountType, MountVolumeOptions},
    query_parameters::{CreateContainerOptionsBuilder, RemoveContainerOptionsBuilder},
};
use podnest_core::{Error, Result, new_id};
use tokio::{
    io::{AsyncRead, AsyncWriteExt},
    time::timeout,
};

use super::{docker_error, is_missing};
use crate::host::{ENVIRONMENT, ExecOutput, HELPER_IMAGE, Host, MANAGED, exec::Running};

const MB: i64 = 1024 * 1024;
/// It ends by itself, also when `engine` crashed. A download may take this long.
pub const LIVES: Duration = Duration::from_secs(60 * 60);
const WAIT: Duration = Duration::from_secs(60);

/// The rest of a longer answer is dropped.
const LARGEST_ANSWER: usize = 8 * 1024 * 1024;

pub struct Helper {
    docker: Docker,
    name: String,
}

impl Helper {
    /// `Error::NotFound` unless the volume belongs to this environment.
    pub async fn start(
        host: &dyn Host,
        volume: &str,
        environment_id: &str,
        write: bool,
    ) -> Result<Self> {
        let inside = host.inside().await?;
        // A volume that no app has used yet is not there, and Docker would make a wrong one.
        let found = match inside.docker.inspect_volume(volume).await {
            Ok(found) => found,
            Err(error) if is_missing(&error) => {
                return Err(Error::conflict(
                    "This volume is still empty. It is made when its app starts for the first time.",
                ));
            }
            Err(error) => return Err(docker_error(error)),
        };
        let has = |label: &str, value: &str| found.labels.get(label).is_some_and(|it| it == value);
        // One with options can be any folder of the server under another name.
        let plain = found.driver == "local" && found.options.is_empty();
        if !has(MANAGED, "true") || !has(ENVIRONMENT, environment_id) || !plain {
            return Err(Error::not_found("volume"));
        }
        host.pull_image(HELPER_IMAGE).await?;

        let mount = Mount {
            typ: Some(MountType::VOLUME),
            source: Some(volume.to_owned()),
            target: Some("/volume".into()),
            read_only: Some(!write),
            volume_options: Some(MountVolumeOptions { no_copy: Some(true), ..Default::default() }),
            ..Default::default()
        };
        // The files can belong to any user.
        let rights: &[&str] =
            if write { &["DAC_OVERRIDE", "CHOWN", "FOWNER"] } else { &["DAC_READ_SEARCH"] };
        let body = ContainerCreateBody {
            image: Some(HELPER_IMAGE.into()),
            cmd: Some(vec!["sleep".into(), LIVES.as_secs().to_string()]),
            user: Some("0:0".into()),
            labels: Some(HashMap::from([("dev.podnest.part".into(), "files".into())])),
            host_config: Some(HostConfig {
                auto_remove: Some(true),
                network_mode: Some("none".into()),
                readonly_rootfs: Some(true),
                mounts: Some(vec![mount]),
                memory: Some(64 * MB),
                memory_swap: Some(64 * MB),
                pids_limit: Some(32),
                init: Some(true),
                cap_drop: Some(vec!["ALL".into()]),
                cap_add: Some(rights.iter().map(|right| (*right).into()).collect()),
                security_opt: Some(vec!["no-new-privileges".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };
        // Made first, so that it is also removed if starting fails or nobody waits any more.
        let helper = Self { docker: inside.streams, name: new_id("podnest-files") };
        let options = CreateContainerOptionsBuilder::default().name(&helper.name).build();
        inside.docker.create_container(Some(options), body).await.map_err(docker_error)?;
        inside.docker.start_container(&helper.name, None).await.map_err(docker_error)?;
        Ok(helper)
    }

    /// Starts a shell script. `values` are its `$1`, `$2` and so on, and are never read as code.
    pub async fn start_script(
        &self,
        script: &str,
        values: &[&str],
        input: bool,
    ) -> Result<Running> {
        let command = [&["sh", "-c", script, "files"], values].concat();
        let options = CreateExecOptions {
            attach_stdin: Some(input),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command.into_iter().map(str::to_owned).collect()),
            ..Default::default()
        };
        let docker = self.docker.clone();
        let exec = docker.create_exec(&self.name, options).await.map_err(docker_error)?;
        let started = docker.start_exec(&exec.id, None::<StartExecOptions>).await;
        match started.map_err(docker_error)? {
            StartExecResults::Attached { output, input } => {
                Ok(Running { docker, id: exec.id, output, input })
            }
            StartExecResults::Detached => Err(anyhow!("Docker did not attach").into()),
        }
    }

    /// Runs a script to its end. The second value is `false` if the answer was cut.
    pub async fn run(
        &self,
        script: &str,
        values: &[&str],
        mut input: Option<&[u8]>,
    ) -> Result<(ExecOutput, bool)> {
        let input = input.as_mut().map(|input| input as &mut (dyn AsyncRead + Send + Unpin));
        self.run_with(script, values, input, WAIT).await
    }

    /// The same with an input that may still be on its way. If it breaks off, the script gets only a
    /// part, so it has to check the size.
    pub async fn run_with(
        &self,
        script: &str,
        values: &[&str],
        input: Option<&mut (dyn AsyncRead + Send + Unpin)>,
        longest: Duration,
    ) -> Result<(ExecOutput, bool)> {
        let work = async {
            let mut running = self.start_script(script, values, input.is_some()).await?;
            let mut to = std::mem::replace(&mut running.input, Box::pin(tokio::io::sink()));
            let send = async {
                // If the script ends early, its exit code says why.
                if let Some(input) = input {
                    tokio::io::copy(input, &mut to).await.ok();
                }
                to.shutdown().await.ok();
            };
            let receive = async {
                let mut output = ExecOutput::default();
                while let Some(part) = running.next().await.map_err(docker_error)? {
                    match part {
                        LogOutput::StdErr { message } => output.err.extend_from_slice(&message),
                        part => output.out.extend_from_slice(&part.into_bytes()),
                    }
                    if output.out.len() + output.err.len() > LARGEST_ANSWER {
                        return Ok((output, false));
                    }
                }
                output.exit_code = running.exit_code().await?;
                Ok::<_, Error>((output, true))
            };
            tokio::join!(send, receive).1
        };
        let slow = |_| Error::conflict("The files did not answer in time. Try again.");
        timeout(longest, work).await.map_err(slow)?
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let (docker, name) = (self.docker.clone(), std::mem::take(&mut self.name));
        tokio::spawn(async move {
            let options = RemoveContainerOptionsBuilder::default().force(true).build();
            docker.remove_container(&name, Some(options)).await.ok();
        });
    }
}
