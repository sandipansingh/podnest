//! The only way from `engine` to the server itself, outside of every container.
//!
//! `engine` runs in a container, so it starts a small one that steps into the server's first
//! process and becomes a part of the server. That gives a command full control, so:
//! - Only the features in `Task` use this. Each checks first that the owner of the install asked for
//!   it, and writes that in the history. `web` has no Docker and cannot do any of it. The one that
//!   nobody asks for is `Task::Visitors`: a fixed script that gets nothing but port numbers.
//! - The image and all rights are fixed here. Nobody can choose them.
//! - The container lives only for its one task, and never longer than the task may take, also when
//!   `engine` stops. Every process that was started in it ends with it.
//!
//! Never make a second way. If a new feature needs this, it gets a `Task` here and a review.

use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};

use bollard::{
    Docker,
    container::AttachContainerResults,
    models::{ContainerCreateBody, HostConfig, HostConfigLogConfig},
    query_parameters::{
        AttachContainerOptionsBuilder, CreateContainerOptionsBuilder, KillContainerOptionsBuilder,
        ListContainersOptionsBuilder, RemoveContainerOptionsBuilder,
    },
};
use futures_util::TryStreamExt;
use podnest_core::{Error, OrInternal, Result, new_id};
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
    /// Leads visitors to Caddy's new config, see `routes/handover.rs`.
    Visitors,
}

impl Task {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Safety => "safety",
            Self::Job => "job",
            Self::Terminal => "terminal",
            Self::Visitors => "visitors",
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
            // Longer than its script waits.
            Self::Visitors => hour / 30,
        }
    }
}

/// `first` is the process to step into.
fn body(first: u32, task: Task, command: &[String]) -> ContainerCreateBody {
    let (limit, first) = (task.limit().as_secs().to_string(), first.to_string());
    let enter = ["timeout", "-s", "KILL", &limit, "nsenter", "-t", &first];
    let enter = enter.into_iter().chain(["-m", "-u", "-i", "-n", "-p", "--"]);
    with_all_rights(task, enter.map(str::to_owned).chain(command.iter().cloned()).collect())
}

fn with_all_rights(task: Task, command: Vec<String>) -> ContainerCreateBody {
    let typed = task == Task::Terminal;
    ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(command),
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

/// Why nothing ran on the server, in words for its owner, if the container could not step out of
/// itself. Some machines allow that to no container, also not to one with all rights. `said` is all
/// that came, and must lack the end that the command itself writes.
pub fn kept_out(said: &[u8]) -> Option<Error> {
    let said = String::from_utf8_lossy(said);
    let reason = said.trim().lines().next().filter(|line| line.starts_with("nsenter: "))?;
    let reason: String = reason.chars().filter(|c| !c.is_control()).take(200).collect();
    Some(Error::conflict(format!(
        "Podnest cannot get from its container to this server, so it cannot do this here. Some \
         cloud machines do not allow that. Use SSH instead. The server said: {reason}"
    )))
}

/// Removes those that were made long ago and never started, because `engine` stopped in between.
/// Docker does it alone only after a start. A day, because the clock of another server may be wrong.
async fn remove_unstarted(docker: &Docker, now: SystemTime) -> Result<()> {
    let filters =
        HashMap::from([("label", vec!["dev.podnest.part=on-server"]), ("status", vec!["created"])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&filters).build();
    let long_ago =
        now.duration_since(SystemTime::UNIX_EPOCH).internal()?.as_secs() as i64 - 24 * 60 * 60;
    for found in docker.list_containers(Some(options)).await.internal()? {
        if let Some(id) = found.id.filter(|_| found.created.is_some_and(|at| at < long_ago)) {
            // Another one may do the same right now. Without force, one that runs stays.
            docker.remove_container(&id, None).await.ok();
        }
    }
    Ok(())
}

/// Makes the container, but does not start it. Returns its name. Needs `IMAGE`.
pub async fn make(docker: &Docker, first: u32, task: Task, command: &[String]) -> Result<String> {
    create(docker, task, body(first, task, command)).await
}

async fn create(docker: &Docker, task: Task, body: ContainerCreateBody) -> Result<String> {
    remove_unstarted(docker, SystemTime::now()).await?;
    let name = new_id("podnest-on-server");
    let options = CreateContainerOptionsBuilder::default().name(&name).build();
    docker.create_container(Some(options), body).await.internal()?;
    tracing::info!("{name} does something on the server itself: {}", task.name());
    Ok(name)
}

/// Makes and starts it, and returns what the command writes.
pub async fn run(docker: &Docker, first: u32, task: Task, command: &[String]) -> Result<BoxRead> {
    start(docker, make(docker, first, task, command).await?).await
}

async fn start(docker: &Docker, name: String) -> Result<BoxRead> {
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

/// Steps into the network of a container and nothing else of it, and takes the programs of the
/// server itself. Those it finds through the parent of the container's process, which is Docker's.
/// Another process may have got the number of one that just ended, so it looks.
const INTO_NETWORK: &str = r#"grep -qF "$1" "/proc/$2/cgroup" || { echo 'it does not run'; exit 1; }
net=$2; shift 2
docker=$(sed -n 's/^PPid:[^0-9]*//p' "/proc/$net/status")
exec nsenter -t "$net" -n nsenter -t "$docker" -m -- sh -c "$@""#;

/// Runs this script in the network of Caddy's container. Only for `routes/handover.rs`. Returns the
/// name of its container too.
pub(crate) async fn lead_visitors(
    docker: &Docker,
    container: &str,
    script: &'static str,
    ports: &[String],
) -> Result<(String, BoxRead)> {
    if !super::local::has_image(docker, IMAGE).await? {
        super::local::download(docker, IMAGE, None).await?;
    }
    let found = docker.inspect_container(container, None).await.internal()?;
    let process = found.state.and_then(|state| state.pid).filter(|pid| *pid > 0);
    let (Some(id), Some(process)) = (found.id, process) else {
        return Err(Error::conflict("Caddy does not run."));
    };
    let task = Task::Visitors;
    let command = lead(&id, process, script, ports);
    let name = create(docker, task, with_all_rights(task, command)).await?;
    Ok((name.clone(), start(docker, name).await?))
}

/// Asks that script to clean up and end now.
pub(crate) async fn end_leading(docker: &Docker, name: &str) -> Result<()> {
    let options = KillContainerOptionsBuilder::default().signal("SIGTERM").build();
    docker.kill_container(name, Some(options)).await.internal()
}

fn lead(id: &str, process: i64, script: &str, ports: &[String]) -> Vec<String> {
    let limit = Task::Visitors.limit().as_secs().to_string();
    let process = process.to_string();
    let words = ["timeout", "-s", "KILL", &limit, "sh", "-c", INTO_NETWORK, "sh", id, &process];
    let words = words.into_iter().chain([script, "sh"]).map(str::to_owned);
    words.chain(ports.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_that_was_never_started_is_removed_later() {
        let docker = Docker::connect_with_local_defaults().unwrap();
        let pull = std::process::Command::new("docker").args(["pull", "-q", IMAGE]).status();
        assert!(pull.unwrap().success());
        let name = new_id("podnest-test-on-server");
        let options = CreateContainerOptionsBuilder::default().name(&name).build();
        // An ordinary container with the same labels.
        let made = body(1, Task::Job, &[]);
        let made = ContainerCreateBody { host_config: None, cmd: None, ..made };
        docker.create_container(Some(options), made).await.unwrap();
        remove_unstarted(&docker, SystemTime::now()).await.unwrap();
        docker.inspect_container(&name, None).await.expect("it was just made");
        let later = SystemTime::now() + Duration::from_secs(25 * 60 * 60);
        remove_unstarted(&docker, later).await.unwrap();
        assert!(docker.inspect_container(&name, None).await.is_err());
    }

    #[test]
    fn only_a_container_that_was_kept_out_is_told_so() {
        let said = b"nsenter: can't open '/proc/1/ns/ipc': Permission denied\n";
        let why = kept_out(said).unwrap().public_message();
        assert!(why.ends_with("'/proc/1/ns/ipc': Permission denied"), "{why}");
        for other in ["", "sh: nsenter: not found", "report\nnsenter: no"] {
            assert!(kept_out(other.as_bytes()).is_none(), "{other}");
        }
    }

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
