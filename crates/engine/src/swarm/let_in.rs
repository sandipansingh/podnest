//! Tells the server firewall of each server which others are in its Swarm, if the owner has that
//! firewall or switches it on later. Without this, no copy would reach another one.
//!
//! The database knows who was told, so that every server hears when it is over: also one that was
//! drained, that left the Swarm, or that was away at that moment.

use std::{collections::HashMap, net::IpAddr, sync::Mutex, time::Duration};

use bollard::models::LocalNodeState;
use podnest_actions::areas::swarm::{self as saved, Placed, Told};
use podnest_core::{Error, Result};
use podnest_db::{entities::servers, sea_orm::EntityTrait};
use tokio::time::{Instant, timeout};

use super::firewall::shell;
use crate::{Engine, server_safety::let_swarm_in};

const LONGEST_LOOK: Duration = Duration::from_secs(15);
/// So that nothing is closed for a project that is just coming.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// How often in a row it failed on a server, and when it may be tried again by itself. On Podnest's
/// own server, each try needs a container with full rights.
static FAILED: Mutex<Option<HashMap<String, (usize, Instant)>>> = Mutex::new(None);

fn wait_after(failures: usize) -> Duration {
    let minutes = [1, 5, 30];
    Duration::from_secs(60 * minutes[failures.clamp(1, minutes.len()) - 1])
}

fn may_try(server_id: &str) -> bool {
    let failed = FAILED.lock().unwrap_or_else(|broken| broken.into_inner());
    let last = failed.as_ref().and_then(|all| all.get(server_id));
    last.is_none_or(|(_, next)| Instant::now() >= *next)
}

fn remember(server_id: &str, worked: bool) {
    let mut failed = FAILED.lock().unwrap_or_else(|broken| broken.into_inner());
    let all = failed.get_or_insert_default();
    if worked {
        all.remove(server_id);
    } else {
        let failures = all.get(server_id).map_or(0, |(failures, _)| *failures) + 1;
        all.insert(server_id.to_owned(), (failures, Instant::now() + wait_after(failures)));
    }
}

async fn tell(engine: &Engine, server_id: &str, addresses: &[IpAddr]) -> Result<()> {
    let result = async { let_swarm_in(&shell(engine, server_id).await?, addresses).await }.await;
    remember(server_id, result.is_ok());
    result.inspect_err(|error| {
        tracing::error!("the server firewall of {server_id} for a Swarm: {error:?}");
    })
}

async fn save(engine: &Engine, server_id: &str, told: Option<&Told>) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    saved::tell(&tx, server_id, told).await?;
    tx.commit().await
}

/// The caller has saved where the project is before, so that `close` sees it.
pub(super) async fn open(
    engine: &Engine,
    server_id: &str,
    wanted: Told,
    is_deploy: bool,
) -> Result<()> {
    let _turn = ONE_AT_A_TIME.lock().await;
    let why = "Its firewall could not be told to let the other servers of the Docker Swarm in. \
               Check the server again, then deploy.";
    let mut wanted = Told { done: true, ..wanted };
    if !is_deploy {
        let all = saved::all_told(engine.cx.db.read()).await?;
        if all.iter().any(|(id, told)| id == server_id && *told == wanted) {
            return Ok(());
        }
        if !may_try(server_id) {
            return Err(Error::conflict(why));
        }
    }
    wanted.done = false;
    save(engine, server_id, Some(&wanted)).await?;
    let addresses: Vec<IpAddr> = wanted.addresses.iter().copied().collect();
    tell(engine, server_id, &addresses).await.map_err(|_| Error::conflict(why))?;
    wanted.done = true;
    save(engine, server_id, Some(&wanted)).await
}

/// What a server says about itself.
#[derive(Debug, PartialEq)]
enum Now {
    /// No answer, so it may still be in its Swarm.
    Unknown,
    /// Its ID in the Swarm, if it is in one.
    In(Option<String>),
}

fn is_needed(told: &Told, now: &Now, projects: &[(String, Placed)]) -> bool {
    let is_there = match now {
        Now::Unknown => true,
        Now::In(node) => node.as_ref() == Some(&told.node),
    };
    is_there && projects.iter().any(|(_, placed)| placed.cluster == told.cluster)
}

async fn ask(engine: &Engine, server_id: &str) -> Now {
    let look = async {
        let docker = engine.caddy(server_id).await?.docker()?;
        docker.info().await.map_err(super::network::explain)
    };
    let Ok(Ok(info)) = timeout(LONGEST_LOOK, look).await else { return Now::Unknown };
    let Some(swarm) = info.swarm else { return Now::Unknown };
    match swarm.local_node_state {
        Some(LocalNodeState::INACTIVE) => Now::In(None),
        Some(LocalNodeState::ACTIVE) => Now::In(swarm.node_id),
        _ => Now::Unknown,
    }
}

/// Closes each server that is in no Swarm with a project any more. What does not work now is tried
/// again by the job that comes every minute.
pub(super) async fn close(engine: &Engine) -> Result<()> {
    for (server_id, told) in saved::all_told(engine.cx.db.read()).await? {
        let now = ask(engine, &server_id).await;
        let _turn = ONE_AT_A_TIME.lock().await;
        let db = engine.cx.db.read();
        let latest = saved::all_told(db).await?;
        let is_same = latest.iter().any(|(id, latest)| *id == server_id && *latest == told);
        if !is_same || is_needed(&told, &now, &saved::all(db).await?) {
            continue;
        }
        if servers::Entity::find_by_id(&server_id).one(db).await?.is_none() {
            // It was taken out of Podnest, so nobody can tell it anything.
            save(engine, &server_id, None).await?;
            continue;
        }
        if may_try(&server_id) && tell(engine, &server_id, &[]).await.is_ok() {
            save(engine, &server_id, None).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_closed_when_it_is_not_needed() {
        let on = |cluster: &str| {
            ("svc_1".to_owned(), Placed { cluster: cluster.into(), ..Default::default() })
        };
        let told = Told { cluster: "one".into(), node: "n1".into(), ..Default::default() };
        let is_in = |node: &str| Now::In(Some(node.to_owned()));
        // It does not matter whether the project uses this server.
        assert!(is_needed(&told, &is_in("n1"), &[on("two"), on("one")]));
        assert!(is_needed(&told, &Now::Unknown, &[on("one")]));
        // Only another Swarm has a project.
        assert!(!is_needed(&told, &is_in("n1"), &[on("two")]));
        // It left, or is in another Swarm now.
        assert!(!is_needed(&told, &Now::In(None), &[on("one")]));
        assert!(!is_needed(&told, &is_in("n7"), &[on("one")]));
        // The last project is gone, and the server does not answer.
        assert!(!is_needed(&told, &Now::Unknown, &[]));
    }

    #[test]
    fn a_failure_is_not_tried_again_at_once() {
        let minutes: Vec<u64> = (1..=5).map(|n| wait_after(n).as_secs() / 60).collect();
        assert_eq!(minutes, [1, 5, 30, 30, 30]);
        assert!(may_try("srv_a"));
        remember("srv_a", false);
        assert!(!may_try("srv_a") && may_try("srv_b"));
        remember("srv_a", true);
        assert!(may_try("srv_a"));
    }
}
