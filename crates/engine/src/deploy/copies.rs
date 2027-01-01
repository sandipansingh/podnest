//! The containers of one version on one server. The first has the deploy's ID as its name, and the
//! others that ID with a number, such as `dep_1-2`.

use podnest_actions::areas::{
    autoscale::copies_now,
    services::{copies, most_copies, only_jobs},
    spread::{copies_of, is_single},
};
use podnest_core::{ContainerSpec, Result};
use podnest_db::entities::deploys;

use crate::{Engine, host::Host};

/// The label with the number of a copy, from 2 on.
pub const COPY: &str = "dev.podnest.copy";

/// All containers that a version can have.
pub(crate) fn names(row: &deploys::Model) -> Vec<String> {
    up_to(row, most_copies(&row.settings.0))
}

/// Those that it always has. An app on several servers has no more.
pub(crate) fn least(row: &deploys::Model) -> Vec<String> {
    up_to(row, copies(&row.settings.0))
}

fn up_to(row: &deploys::Model, most: u16) -> Vec<String> {
    (1..=most).map(|copy| name(&row.id, copy)).collect()
}

pub(crate) fn name(deploy_id: &str, copy: u16) -> String {
    if copy == 1 { deploy_id.to_owned() } else { format!("{deploy_id}-{copy}") }
}

/// The containers that have to run when it starts now. The app may have got a volume or a port since
/// its deploy, and several copies must never write to the same files. If the number follows how busy
/// the app is, `autoscale` chose it. None for an app that only has scheduled jobs.
pub(crate) async fn wanted(engine: &Engine, row: &deploys::Model) -> Result<Vec<String>> {
    let (db, id, settings) = (engine.cx.db.read(), &row.service_id, &row.settings.0);
    if only_jobs(settings) {
        return Ok(Vec::new());
    }
    if most_copies(settings) == 1 {
        return Ok(up_to(row, 1));
    }
    if is_single(db, id).await? {
        return Ok(up_to(row, 1));
    }
    if most_copies(settings) > copies(settings) && !copies_of(db, id).await?.is_empty() {
        return Ok(least(row));
    }
    Ok(up_to(row, copies_now(db, id, settings).await?))
}

/// Those that must not be there when others start, because only one may have the app's files. Others
/// that are too many end slowly, see `autoscale`.
pub(super) async fn forbidden(engine: &Engine, row: &deploys::Model) -> Result<Vec<String>> {
    let mut names = names(row);
    let single = names.len() > 1 && is_single(engine.cx.db.read(), &row.service_id).await?;
    Ok(if single { names.split_off(1) } else { Vec::new() })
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

/// Makes the container of a version that of one of its copies.
pub(super) fn set_name(spec: &mut ContainerSpec, deploy_id: &str, name: &str) {
    name.clone_into(&mut spec.name);
    match name.strip_prefix(&format!("{deploy_id}-")) {
        Some(copy) => spec.labels.insert(COPY.to_owned(), copy.to_owned()),
        None => spec.labels.remove(COPY),
    };
}

pub(crate) async fn remove(host: &dyn Host, names: &[String]) -> Result<()> {
    for name in names {
        host.remove(name).await?;
    }
    Ok(())
}
