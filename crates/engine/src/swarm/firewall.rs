//! Podnest's firewall on the bridge through which the containers of a Swarm go out. The script is
//! `install/server/podnest-firewall`, which is on every server, and which the servers run again
//! after a restart, before Docker starts.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    net::IpAddr,
    sync::Mutex,
    time::Duration,
};

use podnest_actions::areas::swarm as saved;
use podnest_core::{Error, Result};

use crate::{
    Engine,
    server_safety::{Shell, let_swarm_in},
};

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
/// Whom the server firewall of each server lets in, since `engine` started. The server keeps it.
static LET_IN: Mutex<Option<HashMap<String, BTreeSet<IpAddr>>>> = Mutex::new(None);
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
    let is_here = matches!(shell, Shell::Here(_));
    let known = || {
        let checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
        checked.as_ref().is_some_and(|all| all.contains(server_id))
    };
    if is_here && !is_deploy && known() {
        return Ok(true);
    }
    let is_right = |said: &str| said.trim() == "right";
    // Almost always it is right already, and then nothing is changed.
    if !is_right(&shell.run(CHECK, LIMIT).await?) {
        let said = shell.run(&format!("{ON}{CHECK}"), LIMIT).await?;
        if !is_right(&said) {
            tracing::error!("the firewall for a Swarm on {server_id}: {}", said.trim());
            return Ok(false);
        }
    }
    if is_here {
        let mut checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
        checked.get_or_insert_default().insert(server_id.to_owned());
    }
    Ok(true)
}

/// The server firewall, if the owner has it or switches it on later, lets the other servers of the
/// Swarm in. Without this, no copy would reach another one.
pub(super) async fn open(
    engine: &Engine,
    server_id: &str,
    others: &BTreeSet<IpAddr>,
    is_deploy: bool,
) -> Result<()> {
    let _rules = RULES.lock().await;
    let known = || {
        let all = LET_IN.lock().unwrap_or_else(|broken| broken.into_inner());
        all.as_ref().and_then(|all| all.get(server_id)) == Some(others)
    };
    if !is_deploy && known() {
        return Ok(());
    }
    let list: Vec<IpAddr> = others.iter().copied().collect();
    let opened = async { let_swarm_in(&shell(engine, server_id).await?, &list).await };
    opened.await.map_err(|error| {
        tracing::error!("the server firewall of {server_id} for a Swarm: {error:?}");
        Error::conflict(
            "Its firewall could not be told to let the other servers of the Docker Swarm in. Check \
             the server again, then deploy.",
        )
    })?;
    let mut all = LET_IN.lock().unwrap_or_else(|broken| broken.into_inner());
    all.get_or_insert_default().insert(server_id.to_owned(), others.clone());
    Ok(())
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
        if let Some(all) = &mut *LET_IN.lock().unwrap_or_else(|broken| broken.into_inner()) {
            all.remove(server_id);
        }
        // Too strict is no danger, so this is not tried again.
        let lifted = async {
            let shell = shell(engine, server_id).await?;
            shell.run(OFF, LIMIT).await?;
            let_swarm_in(&shell, &[]).await
        };
        if let Err(error) = lifted.await {
            tracing::warn!("the firewall for a Swarm stays on {server_id}: {error}");
        }
    }
    Ok(())
}

async fn shell(engine: &Engine, server_id: &str) -> Result<Shell> {
    Ok(match engine.servers.ssh(server_id).await? {
        Some(host) => Shell::There(host),
        None => Shell::Here(engine.host(server_id).await?),
    })
}
