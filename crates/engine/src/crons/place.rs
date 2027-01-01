//! Where a command runs, and how it is started, found again and stopped.
//!
//! Every process of a run has the ID of the run in its environment. Docker cannot stop a command
//! that runs in a container, and after a restart nobody holds it any more, so this is how it is
//! found.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use podnest_actions::areas::{crons::Owner, services::Found};
use podnest_core::{ContainerCommand, Error, Result, Secret};
use podnest_db::{entities::crons, kinds::ServiceKind};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, sleep, timeout},
};

use crate::{
    Engine,
    compose::is_beside,
    deploy::SERVICE,
    host::{BoxRead, ContainerState, ExecOutput, Host, Task, kept_out},
};

/// The label with the name of the service in a Compose file.
const PART: &str = "dev.podnest.compose";
/// How long a command may take to end by itself when it is asked to.
const GRACE: Duration = Duration::from_secs(10);
const GIVE_UP: Duration = Duration::from_secs(60);
/// How long a server may take to find or end the processes of a run, and how much it may say.
const ANSWERS_WITHIN: Duration = Duration::from_secs(30);
const LONGEST_ANSWER: u64 = 64 * 1024;
const LOOK: Duration = Duration::from_millis(500);

/// `$1` is the ID of the run and `$2` the command. The last line says how it ended.
const START: &str = r#"export PODNEST_RUN="$1"
/bin/sh -c "$2" </dev/null 2>&1
printf '\n%s %s\n' "$1" "$?""#;
/// The small container it comes from has other values.
const ON_SERVER: &str =
    "export HOME=/root PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
unset HOSTNAME; cd /root 2>/dev/null || cd /
";
/// Prints the processes of the run `$1`, and sends each the signal `$2`.
const SIGNAL: &str = r#"for p in /proc/[0-9]*; do
  if grep -q "PODNEST_RUN=$1" "$p/environ" 2>/dev/null; then
    echo "${p#/proc/}"; kill -"$2" "${p#/proc/}" 2>/dev/null
  fi
done; echo looked"#;

/// Not secret, and hiding them would make the output hard to read.
const SHOWN: [&str; 9] =
    ["HOME", "HOSTNAME", "LANG", "OLDPWD", "PATH", "PODNEST_RUN", "PWD", "SHLVL", "TERM"];

pub enum Place {
    /// Only the user of a run can find its processes, also when it is not root and root looks.
    Container {
        host: Arc<dyn Host>,
        id: String,
        user: Option<String>,
    },
    Server {
        host: Arc<dyn Host>,
    },
}

impl Place {
    /// The error is for the person who made the job.
    pub async fn find(engine: &Engine, owner: &Owner, cron: &crons::Model) -> Result<Self> {
        let (part, user) = (cron.part.as_deref(), cron.run_as.clone());
        let host = engine.host(owner.server_id()).await?;
        let Owner::Service(found) = owner else { return Ok(Self::Server { host }) };
        let mut there = containers(&*host, found).await?;
        there.retain(|state| match found.service.kind {
            // An older version may still be there for a moment.
            ServiceKind::App => found.service.live_deploy_id.as_ref() == Some(&state.name),
            // One that is there only for an update may be gone soon.
            _ => {
                !is_beside(state)
                    && part.is_none_or(|part| state.labels.get(PART).is_some_and(|own| own == part))
            }
        });
        there.sort_by(|a, b| a.name.cmp(&b.name));
        match there.into_iter().next() {
            Some(state) => Ok(Self::Container { host, id: state.id, user }),
            None => {
                let name = part.unwrap_or(&found.service.name);
                Err(Error::conflict(format!("{name} is not running, so the command cannot run.")))
            }
        }
    }

    /// Every place where a command of this job can still go on.
    pub async fn all(engine: &Engine, owner: &Owner, cron: &crons::Model) -> Result<Vec<Self>> {
        let host = engine.host(owner.server_id()).await?;
        let Owner::Service(found) = owner else { return Ok(vec![Self::Server { host }]) };
        let there = containers(&*host, found).await?;
        Ok(there
            .into_iter()
            .map(|state| {
                let user = cron.run_as.clone();
                Self::Container { host: host.clone(), id: state.id, user }
            })
            .collect())
    }

    /// Makes sure that commands can run here. Returns the values of the env vars they see, which
    /// must not be shown.
    pub async fn secrets(&self) -> Result<BTreeMap<String, Secret>> {
        let (host, id, user) = match self {
            Self::Container { host, id, user } => (host, id, user),
            Self::Server { .. } => {
                self.goes_on("none").await?;
                return Ok(BTreeMap::new());
            }
        };
        let answer = host.exec_with(id, &inside(shell("env -0", &[]), user)).await;
        let answer = answer.map_err(|error| match no_user(&error) {
            true => Error::conflict(format!(
                "This container has no user {}.",
                user.as_deref().unwrap_or_default()
            )),
            false => error,
        })?;
        if answer.exit_code != 0 {
            return Err(Error::conflict(
                "Commands need /bin/sh and env, and this container does not have them.",
            ));
        }
        Ok(answer
            .out
            .split(|byte| *byte == 0)
            .filter_map(|line| {
                let line = String::from_utf8_lossy(line);
                let (name, value) = line.split_once('=')?;
                (!SHOWN.contains(&name)).then(|| (name.to_owned(), Secret::from(value)))
            })
            .collect())
    }

    pub async fn start(&self, run_id: &str, command: &str) -> Result<BoxRead> {
        match self {
            Self::Container { host, id, user } => {
                let command = inside(shell(START, &[run_id, command]), user);
                host.exec_stream_with(id, &command, None).await
            }
            Self::Server { host } => {
                let script = format!("{ON_SERVER}{START}");
                host.run_on_server(Task::Job, &shell(&script, &[run_id, command])).await
            }
        }
    }

    /// Whether anything of a run still goes on.
    pub async fn goes_on(&self, run_id: &str) -> Result<bool> {
        self.signal(run_id, "0").await
    }

    /// Asks the run to end, and then makes it.
    pub async fn stop(&self, run_id: &str) -> Result<()> {
        let start = Instant::now();
        let mut asked = false;
        loop {
            let signal = match asked {
                false => "TERM",
                true if start.elapsed() < GRACE => "0",
                true => "KILL",
            };
            match self.signal(run_id, signal).await {
                Ok(false) => return Ok(()),
                Ok(true) => asked = true,
                Err(error) if start.elapsed() > GIVE_UP => return Err(error),
                // Docker or the server may be busy. The command must not live on because of that.
                Err(error) => tracing::warn!("could not stop the run {run_id} yet: {error}"),
            }
            if start.elapsed() > GIVE_UP {
                return Err(Error::conflict("The command could not be stopped."));
            }
            sleep(LOOK).await;
        }
    }

    async fn signal(&self, run_id: &str, signal: &str) -> Result<bool> {
        let command = shell(SIGNAL, &[run_id, signal]);
        let found = match self {
            Self::Container { host, id, user } => {
                match host.exec_with(id, &inside(command, user)).await {
                    // Without a shell no command ever started. A project may have such containers.
                    Ok(answer) if no_shell(&answer) => return Ok(false),
                    Ok(answer) => answer.out,
                    Err(error) if no_user(&error) => return Ok(false),
                    Err(error) => {
                        // A container that stopped took its processes with it.
                        let state = host.state(id).await?;
                        if state.is_some_and(|state| state.running) {
                            return Err(error);
                        }
                        return Ok(false);
                    }
                }
            }
            Self::Server { host } => {
                let read = async {
                    let mut found = Vec::new();
                    let output = host.run_on_server(Task::Job, &command).await?;
                    output.take(LONGEST_ANSWER).read_to_end(&mut found).await?;
                    Ok::<_, Error>(found)
                };
                let late = |_| Error::conflict("The server did not answer in time.");
                timeout(ANSWERS_WITHIN, read).await.map_err(late)??
            }
        };
        // Without the last line, nobody looked, and what was written is only the reason.
        let found = String::from_utf8_lossy(&found);
        match found.trim().strip_suffix("looked") {
            Some(found) => Ok(!found.trim().is_empty()),
            None => {
                tracing::warn!("could not look for a scheduled job: {}", found.trim());
                Err(kept_out(found.as_bytes()).unwrap_or_else(|| {
                    Error::conflict("Podnest cannot run commands there. Its log says why.")
                }))
            }
        }
    }
}

/// Docker writes this itself, in the place of the command.
fn no_shell(answer: &ExecOutput) -> bool {
    let said = [&answer.out[..], &answer.err[..]].concat();
    let said = String::from_utf8_lossy(&said);
    matches!(answer.exit_code, 126 | 127)
        && said.contains("\"/bin/sh\": stat /bin/sh: no such file")
}

async fn containers(host: &dyn Host, found: &Found) -> Result<Vec<ContainerState>> {
    let mut all = host.list().await?;
    all.retain(|state| state.running && state.labels.get(SERVICE) == Some(&found.service.id));
    Ok(all)
}

fn inside(command: Vec<String>, user: &Option<String>) -> ContainerCommand {
    ContainerCommand::new(command).user(user.clone())
}

/// Docker looks a name up in the container. Without such a user no command ever started there.
fn no_user(error: &Error) -> bool {
    let said = error.public_message();
    said.contains("unable to find user") || said.contains("unable to find group")
}

fn shell(script: &str, values: &[&str]) -> Vec<String> {
    ["/bin/sh", "-c", script, "podnest"]
        .into_iter()
        .chain(values.iter().copied())
        .map(str::to_owned)
        .collect()
}
