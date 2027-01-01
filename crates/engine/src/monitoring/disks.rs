//! Disks that fill up.

use std::time::Duration;

use anyhow::anyhow;
use podnest_core::Result;
use podnest_db::entities::servers;
use podnest_integrations::notifications::Level;
use tokio::time::timeout;

use super::{
    Watch,
    servers::answers,
    trouble::{Known, Subject, notice, team_of},
};
use crate::host::DiskSpace;

const FULL_PERCENT: u64 = 80;
/// Lower than `FULL_PERCENT`, so that a disk around the limit does not send message after message.
pub(crate) const ROOM_PERCENT: u64 = 75;
const TIMEOUT: Duration = Duration::from_secs(20);

pub async fn check(watch: &Watch<'_>, servers: &[servers::Model]) -> Result<()> {
    let known = Known::load(watch, "disk.full").await?;
    for server in servers.iter().filter(|server| answers(server)) {
        // One server that does not tell must not hide the others.
        let disk = match ask(watch, &server.id).await {
            Ok(disk) => disk,
            Err(error) => {
                tracing::warn!("the disk of {} could not be checked: {error}", server.name);
                continue;
            }
        };
        let (name, subject) = (&server.name, Subject::Server(server.id.clone()));
        let used = used_percent(&disk);
        if used >= FULL_PERCENT || disk.is_full() {
            let Some(team_id) = team_of(watch, server).await? else { continue };
            let free = disk.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let title = format!("The disk of {name} is {used}% full");
            let text = format!("{free:.1} GB is free. Builds stop when less than 2 GB is left.");
            let notice = notice(watch, "disk.full", Level::Warning, title, text);
            known.open(watch, &team_id, subject, notice).await?;
        } else if used < ROOM_PERCENT {
            let title = format!("The disk of {name} has room again");
            let text = format!("It is {used}% full.");
            let notice = notice(watch, "disk.ok", Level::Success, title, text);
            known.close(watch, &subject, notice).await?;
        }
    }
    Ok(())
}

async fn ask(watch: &Watch<'_>, server_id: &str) -> Result<DiskSpace> {
    let ask = async { watch.hosts.host(server_id).await?.disk().await };
    timeout(TIMEOUT, ask).await.unwrap_or_else(|_| Err(anyhow!("it takes too long").into()))
}

pub(crate) fn used_percent(disk: &DiskSpace) -> u64 {
    let used = disk.total_bytes.saturating_sub(disk.free_bytes);
    (u128::from(used) * 100 / u128::from(disk.total_bytes.max(1))) as u64
}
