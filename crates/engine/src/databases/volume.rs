//! Notices when a database's data is gone, such as after a disk was not mounted.
//!
//! Docker makes a missing volume again without a word, and a database fills an empty one with a new,
//! empty database. So the first start leaves a small file next to the data, and later starts look
//! for it first.

use std::time::Duration;

use anyhow::Context;
use podnest_core::{ContainerSpec, Error, Mount, Result, new_id};
use podnest_db::{
    Db,
    entities::volumes,
    sea_orm::{ActiveModelTrait, ActiveValue::Set},
};
use tokio::time::{Instant, sleep};

use super::run_in;
use crate::host::Host;

const FILE: &str = ".podnest";
/// Where `check` sees the volume. Not at its usual place, because some images write there at every
/// start, and the check may only read.
const CHECKED: &str = "/podnest-check";
const TIMEOUT: Duration = Duration::from_secs(60);
/// The script ran, and the file is not there.
const MISSING: i64 = 44;

fn folder<'a>(spec: &'a ContainerSpec, volume_id: &str) -> Result<&'a Mount> {
    let mount = spec.mounts.iter().find(|mount| mount.source == volume_id);
    Ok(mount.with_context(|| format!("{} does not use its volume", spec.name))?)
}

fn script(script: &str, folder: &str, marker: &str) -> Vec<String> {
    let file = format!("{}/{FILE}", folder.trim_end_matches('/'));
    ["sh", "-c", script, "marker", &file, marker].map(String::from).into()
}

/// Leaves the file in the volume of a running database.
pub async fn mark(
    db: &Db,
    host: &dyn Host,
    spec: &ContainerSpec,
    volume: &volumes::Model,
) -> Result<volumes::Model> {
    let marker = new_id("mark");
    let folder = &folder(spec, &volume.id)?.target;
    // Saved on the disk before Podnest relies on it.
    let command = script(r#"printf %s "$2" > "$1" && sync"#, folder, &marker);
    run_in(host, &spec.name, &command).await?;
    let tx = db.begin_write().await?;
    let row = volumes::ActiveModel {
        id: Set(volume.id.clone()),
        marker_id: Set(Some(marker)),
        ..Default::default()
    };
    let row = row.update(&*tx).await?;
    tx.commit().await?;
    Ok(row)
}

/// Fails if the volume does not hold the file. The database itself may still run.
pub async fn check(
    host: &dyn Host,
    spec: &ContainerSpec,
    volume_id: &str,
    marker: &str,
) -> Result<()> {
    let mount = folder(spec, volume_id)?;
    let look = format!(r#"[ "$(cat "$1" 2>/dev/null)" = "$2" ] || exit {MISSING}"#);
    // The database's own image, because it is already on the server.
    let helper = ContainerSpec {
        name: format!("check-{volume_id}"),
        image: spec.image.clone(),
        command: Some(script(&look, CHECKED, marker)),
        environment_id: spec.environment_id.clone(),
        mounts: vec![Mount {
            source: mount.source.clone(),
            target: CHECKED.into(),
            read_only: true,
        }],
        memory_mb: 64,
        ..Default::default()
    };
    // Left behind if engine was killed during a check.
    host.remove(&helper.name).await?;
    let id = host.start(&helper).await?;
    let code = exit_code(host, &id).await;
    host.remove(&id).await?;
    match code? {
        0 => Ok(()),
        MISSING => Err(Error::conflict(
            "The database was not started, because its data is missing on this server. Check that \
             the disk with Docker's volumes is there, or restore a backup.",
        )),
        code => Err(Error::conflict(format!(
            "The database was not started, because its data could not be checked with the image \
             {} (exit code {code}).",
            spec.image
        ))),
    }
}

async fn exit_code(host: &dyn Host, id: &str) -> Result<i64> {
    let start = Instant::now();
    loop {
        let state = host.state(id).await?.context("the check was removed")?;
        if let Some(code) = state.exit_code {
            return Ok(code);
        }
        if start.elapsed() > TIMEOUT {
            return Err(Error::conflict("Checking the database's data took too long."));
        }
        sleep(Duration::from_millis(100)).await;
    }
}
