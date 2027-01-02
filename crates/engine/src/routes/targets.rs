//! Which container answers for each site, in small files that Caddy reads for every request.
//!
//! Replacing Caddy's config closes its server and opens a new one. An HTTP/1.1 request that arrives
//! in that millisecond is dropped, on every site. So the config only names these files, and a
//! switch to another container changes a file and nothing else.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use anyhow::{Context, bail};
use bollard::{
    Docker,
    exec::{StartExecOptions, StartExecResults},
    models::ExecConfig,
};
use podnest_actions::areas::site_rules::certificates::facts;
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
/// For one that says at most why it failed.
pub(super) const SHORT: (Duration, usize) = (Duration::from_secs(10), 16 * 1024);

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

/// From when until when a certificate is good, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Life {
    // First, because the one that ends last is the greatest.
    pub ends_at: i64,
    pub starts_at: i64,
}

/// Prints the name of every file, and the first certificate in those that `$WANTED` names.
/// The others would only be much to read.
const CERTIFICATES: &str = r#"cd /data/caddy/certificates 2>/dev/null || exit 0
find . -name '*.crt' -exec awk '
FNR == 1 { print FILENAME; name = FILENAME; sub(/.*\//, "", name); on = index(ENVIRON["WANTED"], " " name " ") }
on { print }
/-----END CERTIFICATE/ { on = 0 }
' {} +"#;
/// One variable may have 128 KB. For names after that, nobody knows when their certificates end.
const MOST_WANTED: usize = 100 * 1024;

/// The names that Caddy has a certificate for, and for how long if it is one of `wanted`. Of several
/// for one name, it is the one that ends last. Caddy writes the file last, when all is done.
pub(super) async fn certificates(
    docker: &Docker,
    container: &str,
    wanted: impl IntoIterator<Item = String>,
) -> Result<HashMap<String, Option<Life>>> {
    // `/data/caddy/certificates/<issuer>/<name>/<name>.crt`, where `wildcard_` stands for `*`.
    let mut names = " ".to_owned();
    for name in wanted {
        if names.len() + name.len() < MOST_WANTED {
            names += &name.replacen('*', "wildcard_", 1);
            names += ".crt ";
        }
    }
    let command = ["sh", "-c", CERTIFICATES].map(str::to_owned).into();
    let said = ask_with(docker, container, command, vec![format!("WANTED={names}")])
        .await
        .with_context(|| format!("looking for certificates in the container {container}"))
        .internal()?;
    Ok(read_certificates(&said))
}

fn read_certificates(said: &str) -> HashMap<String, Option<Life>> {
    let mut all = HashMap::new();
    for part in format!("\n{said}").split("\n./").skip(1) {
        let (path, pem) = part.split_once('\n').unwrap_or((part, ""));
        let name = path.trim().rsplit('/').next().and_then(|name| name.strip_suffix(".crt"));
        let Some(name) = name else { continue };
        let life = facts(pem).ok();
        let life = life.map(|facts| Life { starts_at: facts.starts_at, ends_at: facts.expires_at });
        let best = all.entry(name.replacen("wildcard_", "*", 1)).or_insert(life);
        *best = Ord::max(*best, life);
    }
    all
}

/// What the scripts here work with.
fn places() -> Vec<String> {
    vec![format!("DIR={DIR}"), format!("CLOSING={CLOSING}")]
}

/// Runs a command that has to work, and gives back what it says.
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
