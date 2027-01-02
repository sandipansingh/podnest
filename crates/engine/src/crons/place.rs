//! Where a command runs, and how it is started, found again and stopped.
//!
//! Docker cannot stop a command that runs in a container, and after a restart nobody holds it any
//! more. So its first shell has the ID of the run in its name, and all its processes have it in
//! their environment. This is how they are found.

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

/// `$1` is the ID of the run and `$2` the command. Its last line says how it ended.
///
/// This shell stays as long as anything of its session does. Without it, a program that the command
/// left in the background as another user could not be found.
const START: &str = r#"export PODNEST_RUN="$1"
/bin/sh -c "$2" </dev/null 2>&1
code=$?
fields() { { read -r l <"$1/stat"; } 2>/dev/null && l=${l##*) }; }
fields "/proc/$$"; set -- "$1" $l; own=$5
left() {
  for p in /proc/[0-9]*; do
    fields "$p" || continue
    set -- $l
    if [ "$4" = "$own" ] && [ "$1" != Z ] && ! grep -q "$0" "$p/cmdline" 2>/dev/null
    then return 0; fi
  done
  return 1
}
printf '\n%s %s\n' "$1" "$code"
[ "${own:-0}" -gt 1 ] || exit 0
while left; do sleep 1; done"#;
/// The name of that shell, with the ID of the run after it.
const NAME: &str = "podnest-run-";
/// The small container it comes from has other values.
const ON_SERVER: &str =
    "export HOME=/root PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
unset HOSTNAME; cd /root 2>/dev/null || cd /
";
/// Prints the processes of the run `$1`, and sends each the signal `$2`.
///
/// They are its first shell, those with the run in their environment, and everything that one of
/// these started or that shares a session with them. The environment is not enough: root in a
/// container cannot read that of another user, and `env -i` and `sudo` empty it.
///
/// - The first shell only gets the signal when it is alone, because the others are found by it.
/// - On a server, the programs that step out of the small container have the name of the run too.
///   They end by themselves, and ending them would end the command without asking it first.
/// - A session of 0 or 1 is not one of ours. 0 stands for one that cannot be seen from here.
/// - The brackets keep this from finding itself.
const SIGNAL: &str = r#"run=$1 signal=$2 all= first= mine=' ' sessions=' '
add() {
  mine="$mine$1 "
  if [ "$2" -gt 1 ]; then sessions="$sessions$2 "; fi
}
for p in /proc/[0-9]*; do
  i=${p#/proc/}
  { read -r l <"$p/stat"; } 2>/dev/null || continue
  name=${l%)*}; name=${name#*(}; l=${l##*) }; set -- $l
  case "$1" in Z|X) continue;; esac
  if grep -q "[p]odnest-run-$run" "$p/cmdline" 2>/dev/null; then
    [ "$name" = sh ] || continue
    first="$first $i"; add "$i" "$4"
  elif grep -q "[P]ODNEST_RUN=$run" "$p/environ" 2>/dev/null; then add "$i" "$4"
  fi
  all="$all $i:$2:$4"
done
more=yes
while [ "$more" ]; do
  more=
  for one in $all; do
    i=${one%%:*} session=${one##*:} parent=${one%:*}; parent=${parent#*:}
    case "$mine" in *" $i "*) continue;; esac
    case "$mine" in *" $parent "*) ;; *)
      case "$sessions" in *" $session "*) ;; *) continue;; esac;;
    esac
    add "$i" "$session"; more=yes
  done
done
others=
for i in $mine; do
  echo "$i"
  case "$first " in *" $i "*) ;; *) others=yes; kill -"$signal" "$i" 2>/dev/null;; esac
done
[ "$others" ] || for i in $first; do kill -"$signal" "$i" 2>/dev/null; done
echo looked"#;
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
        Self::of(engine, owner, cron.part.as_deref(), cron.run_as.clone()).await
    }

    /// `part` is a service of a Compose project. Without `user`, it is the one of the container.
    pub async fn of(
        engine: &Engine,
        owner: &Owner,
        part: Option<&str>,
        user: Option<String>,
    ) -> Result<Self> {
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
        let no_such_user = || {
            let user = user.as_deref().unwrap_or_default();
            Error::conflict(format!("This container has no user {user}."))
        };
        let answer = answer.map_err(|error| match no_user(&error) {
            true => no_such_user(),
            false => error,
        })?;
        if answers_no_user(&answer) {
            return Err(no_such_user());
        }
        if answer.exit_code != 0 {
            return Err(Error::conflict(
                "Commands need /bin/sh and env, and this container does not have them. Change the \
                 job so that it runs without a shell.",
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
        let name = format!("{NAME}{run_id}");
        match self {
            Self::Container { host, id, user } => {
                let command = inside(named(&name, START, &[run_id, command]), user);
                host.exec_stream_with(id, &command, None).await
            }
            Self::Server { host } => {
                let script = format!("{ON_SERVER}{START}");
                host.run_on_server(Task::Job, &named(&name, &script, &[run_id, command])).await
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
                    Ok(answer) if no_shell(&answer) || answers_no_user(&answer) => {
                        return Ok(false);
                    }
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
    names_no_user(&error.public_message())
}

/// Docker 28 writes it as if the command had said it.
fn answers_no_user(answer: &ExecOutput) -> bool {
    answer.exit_code == 126 && names_no_user(&String::from_utf8_lossy(&answer.out))
}

fn names_no_user(said: &str) -> bool {
    said.contains("unable to find user") || said.contains("unable to find group")
}

fn shell(script: &str, values: &[&str]) -> Vec<String> {
    named("podnest", script, values)
}

fn named(name: &str, script: &str, values: &[&str]) -> Vec<String> {
    ["/bin/sh", "-c", script, name]
        .into_iter()
        .chain(values.iter().copied())
        .map(str::to_owned)
        .collect()
}
