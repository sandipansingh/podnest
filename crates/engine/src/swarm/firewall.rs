//! Podnest's firewall on the bridge through which the containers of a Swarm go out. The script is
//! `install/server/podnest-firewall`, which is on every server, and which the servers run again
//! after a restart, before Docker starts.

use std::{collections::HashSet, sync::Mutex, time::Duration};

use podnest_actions::areas::swarm as saved;
use podnest_core::{Error, Result};

use super::tries::{self, What::Guard};
use crate::{Engine, server_safety::Shell};

const LIMIT: Duration = Duration::from_secs(30);
const ON: &str = "/usr/local/lib/podnest/podnest-firewall swarm >&2 ||
  { echo 'wrong: the firewall did not start'; exit 0; }\n";
const OFF: &str = "/usr/local/lib/podnest/podnest-firewall no-swarm";
/// Both ways out of a container: to other machines, and to the server itself. An older script does
/// not know the word "swarm", and somebody may have changed the rules. It always ends well, so that
/// wrong rules are not mixed up with a server that does not answer.
const CHECK: &str = r#"PATH=$PATH:/usr/sbin:/sbin
has() { iptables -w 10 -t mangle -S "$1" | grep -qF -- "$2" || { echo "wrong: $1 $2"; exit 0; }; }
has FORWARD '-i docker_gwbridge -j PODNEST-OUT'
has INPUT '-i docker_gwbridge -j PODNEST-HOST'
has PODNEST-OUT '-d 169.254.0.0/16 -j DROP'
has PODNEST-OUT '-d 10.0.0.0/8 -j DROP'
has PODNEST-HOST '-A PODNEST-HOST -j DROP'
echo right
"#;

/// Podnest's own server was checked since `engine` started. A look needs a container with all
/// rights there, so not every minute. The timer of the script keeps the rules.
static CHECKED_HERE: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// One project must not take the rules away while another one that needs them starts. The lock of a
/// project does not help against that.
static RULES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Puts the firewall on the bridge and looks whether it is there. `false` if it is not. An error
/// only says that the server did not answer.
///
/// The caller has saved where the project is before, so that `lift` sees it.
pub(super) async fn ensure(engine: &Engine, server_id: &str, is_deploy: bool) -> Result<bool> {
    let _rules = RULES.lock().await;
    let shell = shell(engine, server_id).await?;
    // There, a look is cheap, and what is right again must count at once.
    if matches!(shell, Shell::There(_)) {
        return check(&shell, server_id).await;
    }
    let known = {
        let checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
        checked.as_ref().is_some_and(|all| all.contains(server_id))
    };
    if !is_deploy && known {
        return Ok(true);
    }
    if !is_deploy && !tries::may_try(Guard, server_id) {
        // Not "wrong", which would take away what runs.
        return Err(Error::conflict(
            "Podnest's firewall could not be checked on its own server. It is tried again later.",
        ));
    }
    let result = check(&shell, server_id).await;
    let is_right = matches!(result, Ok(true));
    tries::remember(Guard, server_id, is_right);
    let mut checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
    let checked = checked.get_or_insert_default();
    if is_right {
        checked.insert(server_id.to_owned());
    } else {
        checked.remove(server_id);
    }
    result
}

async fn check(shell: &Shell, server_id: &str) -> Result<bool> {
    let is_right = |said: &str| said.trim() == "right";
    // Almost always it is right already, and then nothing is changed.
    if is_right(&shell.run(CHECK, LIMIT).await?) {
        return Ok(true);
    }
    let said = shell.run(&format!("{ON}{CHECK}"), LIMIT).await?;
    if !is_right(&said) {
        tracing::error!("the firewall for a Swarm on {server_id}: {}", said.trim());
    }
    Ok(is_right(&said))
}

/// Other stacks on the Swarm are left alone again. Does nothing while a project of Podnest is, or
/// is about to be, on a Swarm.
pub(super) async fn lift(engine: &Engine, servers: &[String]) -> Result<()> {
    let _rules = RULES.lock().await;
    if !saved::all(engine.cx.db.read()).await?.is_empty() {
        return Ok(());
    }
    for server_id in servers {
        // The Swarm cannot end what runs on a server that it has lost, or that has left it.
        let list = async { engine.host(server_id).await?.list().await };
        if !list.await.is_ok_and(|all| !all.iter().any(super::runs_on_a_swarm)) {
            tracing::warn!(
                "the firewall for a Swarm stays on {server_id}: not all has ended there"
            );
            continue;
        }
        if let Some(all) = &mut *CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner()) {
            all.remove(server_id);
        }
        // Too strict is no danger, so this is not tried again.
        let lifted = async { shell(engine, server_id).await?.run(OFF, LIMIT).await };
        if let Err(error) = lifted.await {
            tracing::warn!("the firewall for a Swarm stays on {server_id}: {error}");
        }
    }
    Ok(())
}

pub(super) async fn shell(engine: &Engine, server_id: &str) -> Result<Shell> {
    Ok(match engine.servers.ssh(server_id).await? {
        Some(host) => Shell::There(host),
        None => Shell::Here(engine.host(server_id).await?),
    })
}
