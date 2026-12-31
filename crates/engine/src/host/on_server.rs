//! The only way from `engine` to the server itself, outside of every container.
//!
//! `engine` runs in a container, so it starts a small one that steps into the server's first
//! process and becomes a part of the server. That gives a command full control, so:
//! - Only the features in `Task` use this. Each checks first that the owner of the install asked for
//!   it, and writes that in the history. `web` has no Docker and cannot do any of it.
//! - The image and all rights are fixed here. Nobody can choose them.
//! - The container lives only for its one task, and never longer than the task may take, also when
//!   `engine` stops. Every process that was started in it ends with it.
//!
//! Never make a second way. If a new feature needs this, it gets a `Task` here and a review.

use std::{collections::HashMap, time::Duration};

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

/// busybox 1.37, for its `nsenter`, because a small server may not have one. By its content and not
/// by its name, so that no other image on the server can take its place.
pub const IMAGE: &str =
    "busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028";

/// The features that may do something on the server itself. On the server Podnest runs on, their
/// actions must also ask `podnest_actions::areas::server_safety::more_on_own_server`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    /// Runs one of the fixed scripts for the firewall, SSH and updates.
    Safety,
    /// A command that the owner wrote and scheduled.
    Job,
    /// The owner types here.
    Terminal,
}

impl Task {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Safety => "safety",
            Self::Job => "job",
            Self::Terminal => "terminal",
        }
    }

    /// The longest that its container lives.
    fn limit(self) -> Duration {
        let hour = Duration::from_secs(60 * 60);
        match self {
            // Long changes go on in a program of the server's own.
            Self::Safety => hour / 6,
            // Each job has a limit of its own. This one is for when nobody is left to stop it.
            Self::Job => hour * 25,
            Self::Terminal => hour * 8,
        }
    }
}

/// `first` is the process to step into.
fn body(first: u32, task: Task, command: &[String]) -> ContainerCreateBody {
    let (limit, first) = (task.limit().as_secs().to_string(), first.to_string());
    let enter = ["timeout", "-s", "KILL", &limit, "nsenter", "-t", &first];
    let enter = enter.into_iter().chain(["-m", "-u", "-i", "-n", "-p", "--"]);
    let typed = task == Task::Terminal;
    ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(enter.map(str::to_owned).chain(command.iter().cloned()).collect()),
        labels: Some(HashMap::from([
            ("dev.podnest.part".into(), "on-server".into()),
            ("dev.podnest.task".into(), task.name().into()),
        ])),
        tty: Some(typed),
        open_stdin: Some(typed),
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
    }
}

/// Makes the container, but does not start it. Returns its name. Needs `IMAGE`.
pub async fn make(docker: &Docker, first: u32, task: Task, command: &[String]) -> Result<String> {
    let name = new_id("podnest-on-server");
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    docker.create_container(Some(options), body(first, task, command)).await.internal()?;
    tracing::info!("{name} does something on the server itself: {}", task.name());
    Ok(name)
}

/// Makes and starts it, and returns what the command writes.
pub async fn run(docker: &Docker, first: u32, task: Task, command: &[String]) -> Result<BoxRead> {
    let name = make(docker, first, task, command).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_only_what_comes_after_the_fixed_part() {
        for task in [Task::Safety, Task::Job, Task::Terminal] {
            // Would be options of the programs before it, if they still read any.
            let command = ["--privileged".to_owned(), "; reboot".to_owned()];
            let made = body(1, task, &command);
            assert_eq!(made.image.as_deref(), Some(IMAGE));
            assert_eq!((made.entrypoint, made.tty), (None, Some(task == Task::Terminal)));
            let words = made.cmd.unwrap();
            let limit = task.limit().as_secs().to_string();
            assert_eq!(words[..5], ["timeout", "-s", "KILL", &limit, "nsenter"]);
            assert_eq!(
                (words[words.len() - 3].as_str(), &words[words.len() - 2..]),
                ("--", &command[..])
            );
            let host = made.host_config.unwrap();
            assert_eq!(
                (host.auto_remove, host.network_mode.as_deref()),
                (Some(true), Some("none"))
            );
            // It reaches files only through the server's first process, and Docker not at all.
            assert!(host.binds.is_none() && host.mounts.is_none());
        }
    }
}
