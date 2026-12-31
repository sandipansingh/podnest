//! Podnest's firewall on the bridge through which the containers of a Swarm go out. The script is
//! `install/server/podnest-firewall`, which is on every server, and which the servers run again
//! after a restart, before Docker starts.

use std::{collections::HashSet, sync::Mutex, time::Duration};

use podnest_core::Result;

use crate::{
    Engine,
    server_safety::{Here, Shell},
};

const LIMIT: Duration = Duration::from_secs(30);
const ON: &str = "/usr/local/lib/podnest/podnest-firewall swarm || exit 1\n";
const OFF: &str = "/usr/local/lib/podnest/podnest-firewall no-swarm";
/// Both ways out of a container: to other machines, and to the server itself. An older script does
/// not know the word "swarm", and somebody may have changed the rules.
const CHECK: &str = r#"PATH=$PATH:/usr/sbin:/sbin
has() { iptables -w 10 -t mangle -S "$1" | grep -qF -- "$2" || { echo "missing: $1 $2" >&2; exit 1; }; }
has FORWARD '-i docker_gwbridge -j PODNEST-OUT'
has INPUT '-i docker_gwbridge -j PODNEST-HOST'
has PODNEST-OUT '-d 169.254.0.0/16 -j DROP'
has PODNEST-OUT '-d 10.0.0.0/8 -j DROP'
has PODNEST-HOST '-A PODNEST-HOST -j DROP'
"#;

/// Podnest's own server was checked since `engine` started. A look needs a container with all
/// rights there, so not every minute. The timer of the script keeps the rules.
static CHECKED_HERE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Puts the firewall on the bridge and looks whether it is there. Fails if it is not.
pub(super) async fn ensure(engine: &Engine, server_id: &str, is_deploy: bool) -> Result<()> {
    let shell = shell(engine, server_id).await?;
    let is_here = matches!(shell, Shell::Here(_));
    let known = || {
        let checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
        checked.as_ref().is_some_and(|all| all.contains(server_id))
    };
    if is_here && !is_deploy && known() {
        return Ok(());
    }
    // Almost always it is right already, and then nothing is changed.
    if shell.run(CHECK, LIMIT).await.is_err() {
        shell.run(&format!("{ON}{CHECK}"), LIMIT).await?;
    }
    if is_here {
        let mut checked = CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner());
        checked.get_or_insert_default().insert(server_id.to_owned());
    }
    Ok(())
}

/// Other stacks on the Swarm are left alone again. Only when no project of Podnest is on it.
pub(super) async fn lift(engine: &Engine, server_id: &str) -> Result<()> {
    if let Some(all) = &mut *CHECKED_HERE.lock().unwrap_or_else(|broken| broken.into_inner()) {
        all.remove(server_id);
    }
    shell(engine, server_id).await?.run(OFF, LIMIT).await.map(drop)
}

async fn shell(engine: &Engine, server_id: &str) -> Result<Shell> {
    Ok(match engine.servers.ssh(server_id).await? {
        Some(host) => Shell::There(host),
        None => Shell::Here(Here::from_env()),
    })
}
