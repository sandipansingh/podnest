//! The containers of one version on one server. The first has the deploy's ID as its name, and the
//! others that ID with a number, such as `dep_1-2`.

use podnest_actions::areas::{services::copies, spread::has_volumes};
use podnest_core::{Error, Result};
use podnest_db::entities::deploys;

use super::sleep::STOP;
use crate::{Engine, host::Host};

/// The label with the number of a copy, from 2 on.
pub const COPY: &str = "dev.podnest.copy";

/// All containers that a version was deployed with.
pub(crate) fn names(row: &deploys::Model) -> Vec<String> {
    (1..=copies(&row.settings.0)).map(|copy| name(&row.id, copy)).collect()
}

pub(crate) fn name(deploy_id: &str, copy: u16) -> String {
    if copy == 1 { deploy_id.to_owned() } else { format!("{deploy_id}-{copy}") }
}

/// The containers that have to run when it starts now. The app may have got a volume since its
/// deploy, and several copies must never write to the same files.
pub(crate) async fn wanted(engine: &Engine, row: &deploys::Model) -> Result<Vec<String>> {
    let mut names = names(row);
    if names.len() > 1 && has_volumes(engine.cx.db.read(), &row.service_id).await? {
        names.truncate(1);
    }
    Ok(names)
}

/// Those that do not run.
pub(crate) async fn missing(host: &dyn Host, names: &[String]) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for name in names {
        if !host.state(name).await?.is_some_and(|state| state.running) {
            missing.push(name.clone());
        }
    }
    Ok(missing)
}

/// Stops all of them at once. Returns whether one was running.
pub(crate) async fn stop(host: &dyn Host, row: &deploys::Model) -> Result<bool> {
    let names = names(row);
    let stops = names.iter().map(async |name| {
        if !host.state(name).await?.is_some_and(|state| state.running || state.restarting) {
            return Ok(false);
        }
        match host.stop(name, STOP).await {
            Ok(()) => Ok(true),
            Err(Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    });
    let stopped: Result<Vec<bool>> =
        futures_util::future::join_all(stops).await.into_iter().collect();
    Ok(stopped?.contains(&true))
}

pub(crate) async fn remove(host: &dyn Host, names: &[String]) -> Result<()> {
    for name in names {
        host.remove(name).await?;
    }
    Ok(())
}
