//! Which container answers for each site, in small files that Caddy reads for every request.
//!
//! Replacing Caddy's config closes its server and opens a new one. An HTTP/1.1 request that arrives
//! in that millisecond is dropped, on every site. So the config only names these files, and a
//! switch to another container changes a file and nothing else.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use anyhow::{Context, bail};
use bollard::{
    Docker,
    exec::{StartExecOptions, StartExecResults},
    models::ExecConfig,
};
use podnest_core::{OrInternal, Result};
use serde_json::Value;
use tokio::time::timeout;

use crate::host::{MOST_OUTPUT, exec::up_to};

use super::Site;
use crate::app_sleep::VISITS;

/// In Caddy's own volume, next to the config it saves, so that both survive a restart together.
const DIR: &str = "/config/podnest/targets";

/// How long one command may write. Another server could go on for ever.
const LONGEST: Duration = Duration::from_secs(120);
const MOST: (Duration, usize) = (LONGEST, MOST_OUTPUT);

/// The host is the name of the file, and the file holds the address to dial.
pub(super) type Targets = BTreeMap<String, String>;

/// While this file is there, Caddy closes each connection after its answer, see `Caddy::apply`.
pub(super) const CLOSING: &str = "/config/podnest/closing";

/// While an app sleeps, there is an empty file with the ID of its service, see `app_sleep`.
pub(crate) const ASLEEP: &str = "/config/podnest/asleep";

/// Arguments: `add` or `replace`, then a name and an address for each site. A file is made under
/// another name first, so that Caddy never reads half of it.
const SCRIPT: &str = r#"set -eu
how=$1; shift
mkdir -p "$DIR"; cd "$DIR"
names=" "
while [ $# -gt 0 ]; do
  names="$names$1 "
  if [ ! -e "$1" ] || { [ "$how" = replace ] && [ "$(cat "$1")" != "$2" ]; }; then
    printf %s "$2" > .new
    mv .new "$1"
  fi
  shift 2
done
[ "$how" = replace ] || exit 0
for name in *; do
  case "$names" in *" $name "*) ;; *) rm -f "$name" ;; esac
done
rm -f "$CLOSING"
# After the targets, so that a request that goes on finds an app that runs.
[ -z "$MAY_SLEEP" ] || mkdir -p "$ASLEEP" "$VISITS"
for id in $SLEEPS; do : > "$ASLEEP/$id"; done
for file in "$ASLEEP"/* "$VISITS"/*; do
  [ -e "$file" ] || continue
  case "$file" in "$ASLEEP"/*) stay=" $SLEEPS " ;; *) stay=" $MAY_SLEEP " ;; esac
  name=${file##*/}
  case "$stay" in *" ${name%%-*} "*) ;; *) rm -f "$file" ;; esac
done"#;

/// The IDs of the apps that may sleep, and of those that do.
#[derive(Default)]
pub(super) struct Sleepers {
    may: BTreeSet<String>,
    now: BTreeSet<String>,
}

impl Sleepers {
    /// Only for sites that `config` accepted, which checks the IDs.
    pub(super) fn of(sites: &[Site]) -> Self {
        let mut all = Self::default();
        for sleep in sites.iter().filter_map(|site| site.sleep.as_ref()) {
            all.may.insert(sleep.service_id.clone());
            if sleep.now {
                all.now.insert(sleep.service_id.clone());
            }
        }
        all
    }

    fn env(&self) -> [String; 4] {
        let list =
            |ids: &BTreeSet<String>| ids.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
        [
            format!("MAY_SLEEP={}", list(&self.may)),
            format!("SLEEPS={}", list(&self.now)),
            format!("ASLEEP={ASLEEP}"),
            format!("VISITS={VISITS}"),
        ]
    }
}

/// The file for a host. Only for hosts that passed `check_host`, which allows no `/`.
pub(super) fn file_name(host: &str) -> String {
    host.replace('*', "_")
}

/// What Caddy fills in with the content of the host's file.
pub(super) fn placeholder(host: &str) -> String {
    format!("{{file.{DIR}/{}}}", file_name(host))
}

/// Adds the sites that have no file yet. The sites that visitors use now stay as they are.
pub(super) async fn add(docker: &Docker, container: &str, targets: &Targets) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    run(docker, container, "add", targets, &Sleepers::default()).await
}

/// Makes these the only sites. From here on, new requests go to the new addresses.
pub(super) async fn replace(
    docker: &Docker,
    container: &str,
    targets: &Targets,
    sleep: &Sleepers,
) -> Result<()> {
    run(docker, container, "replace", targets, sleep).await
}

/// From here on, no connection stays open without a request in it.
pub(super) async fn close_connections(docker: &Docker, container: &str) -> Result<()> {
    set_closing(docker, container, "mkdir -p /config/podnest; : > \"$CLOSING\"").await
}

/// Whether this config looks at that file.
pub(super) fn can_close(config: &Value) -> bool {
    config.to_string().contains(CLOSING)
}

/// As before. `replace` does it too, also after a crash in between.
pub(super) async fn keep_connections(docker: &Docker, container: &str) -> Result<()> {
    set_closing(docker, container, "rm -f \"$CLOSING\"").await
}

async fn set_closing(docker: &Docker, container: &str, script: &str) -> Result<()> {
    let command = ["sh", "-c", script].map(str::to_owned).into();
    exec(docker, container, command, places(), MOST)
        .await
        .map(drop)
        .with_context(|| format!("preparing the container {container} for new sites"))
        .internal()
}

/// Runs inside Caddy's container, because Caddy may be on another server.
async fn run(
    docker: &Docker,
    container: &str,
    how: &str,
    targets: &Targets,
    sleep: &Sleepers,
) -> Result<()> {
    let mut command: Vec<String> = ["sh", "-c", SCRIPT, "sh", how].map(str::to_owned).into();
    for (name, address) in targets {
        command.extend([name.clone(), address.clone()]);
    }
    let mut places = places();
    places.extend(sleep.env());
    ask_with(docker, container, command, places)
        .await
        .map(drop)
        .with_context(|| format!("saving the targets in the container {container}"))
        .internal()
}

/// The names that Caddy has a certificate for. Caddy writes the file last, when all is done.
pub(super) async fn certificates(docker: &Docker, container: &str) -> Result<HashSet<String>> {
    // `/data/caddy/certificates/<issuer>/<name>/<name>.crt`, where `wildcard_` stands for `*`.
    let find = "cd /data/caddy/certificates 2>/dev/null || exit 0; find . -name '*.crt'";
    let said = ask(docker, container, ["sh", "-c", find].map(str::to_owned).into())
        .await
        .with_context(|| format!("looking for certificates in the container {container}"))
        .internal()?;
    let name = |line: &str| {
        let name = line.trim().rsplit('/').next()?.strip_suffix(".crt")?;
        Some(name.replacen("wildcard_", "*", 1))
    };
    Ok(said.lines().filter_map(name).collect())
}

/// What the scripts here work with.
fn places() -> Vec<String> {
    vec![format!("DIR={DIR}"), format!("CLOSING={CLOSING}")]
}

/// Runs a command that has to work, and gives back what it says.
async fn ask(docker: &Docker, container: &str, command: Vec<String>) -> anyhow::Result<String> {
    ask_with(docker, container, command, places()).await
}

async fn ask_with(
    docker: &Docker,
    container: &str,
    command: Vec<String>,
    env: Vec<String>,
) -> anyhow::Result<String> {
    match exec(docker, container, command, env, MOST).await? {
        (0, said) => Ok(said),
        (code, said) => bail!("exit code {code}: {said}"),
    }
}

/// Returns the exit code and everything that was printed.
pub(super) async fn exec(
    docker: &Docker,
    container: &str,
    command: Vec<String>,
    env: Vec<String>,
    (longest, most): (Duration, usize),
) -> anyhow::Result<(i64, String)> {
    let config = ExecConfig {
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        env: Some(env),
        cmd: Some(command),
        ..Default::default()
    };
    let exec = docker.create_exec(container, config).await?;
    let started = docker.start_exec(&exec.id, None::<StartExecOptions>).await?;
    let StartExecResults::Attached { output, .. } = started else {
        bail!("Docker did not attach to the command");
    };
    let said =
        timeout(longest, up_to(most, output)).await.context("the command took too long")??;
    let code = docker.inspect_exec(&exec.id).await?.exit_code.context("no exit code")?;
    Ok((code, String::from_utf8_lossy(&said).into_owned()))
}
