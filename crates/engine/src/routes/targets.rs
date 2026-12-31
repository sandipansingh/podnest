//! Which container answers for each site, in small files that Caddy reads for every request.
//!
//! Replacing Caddy's config closes its server and opens a new one. An HTTP/1.1 request that arrives
//! in that millisecond is dropped, on every site. So the config only names these files, and a
//! switch to another container changes a file and nothing else.

use std::collections::BTreeMap;

use anyhow::{Context, bail};
use bollard::{
    Docker,
    container::LogOutput,
    exec::{StartExecOptions, StartExecResults},
    models::ExecConfig,
};
use futures_util::TryStreamExt;
use podnest_core::{OrInternal, Result};

/// In Caddy's own volume, next to the config it saves, so that both survive a restart together.
const DIR: &str = "/config/podnest/targets";

/// The host is the name of the file, and the file holds the address to dial.
pub(super) type Targets = BTreeMap<String, String>;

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
done"#;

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
    run(docker, container, "add", targets).await
}

/// Makes these the only sites. From here on, new requests go to the new addresses.
pub(super) async fn replace(docker: &Docker, container: &str, targets: &Targets) -> Result<()> {
    run(docker, container, "replace", targets).await
}

/// Runs inside Caddy's container, because Caddy may be on another server.
async fn run(docker: &Docker, container: &str, how: &str, targets: &Targets) -> Result<()> {
    let mut command: Vec<String> = ["sh", "-c", SCRIPT, "sh", how].map(str::to_owned).into();
    for (name, address) in targets {
        command.extend([name.clone(), address.clone()]);
    }
    let done = async {
        match exec(docker, container, command, vec![format!("DIR={DIR}")]).await? {
            (0, _) => Ok(()),
            (code, said) => bail!("exit code {code}: {said}"),
        }
    };
    done.await
        .with_context(|| format!("saving the targets in the container {container}"))
        .internal()
}

/// Returns the exit code and everything that was printed.
pub(super) async fn exec(
    docker: &Docker,
    container: &str,
    command: Vec<String>,
    env: Vec<String>,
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
    let said: Vec<LogOutput> = output.try_collect().await?;
    let code = docker.inspect_exec(&exec.id).await?.exit_code.context("no exit code")?;
    Ok((code, said.iter().map(ToString::to_string).collect()))
}
