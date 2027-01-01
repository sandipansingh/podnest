//! Gives the files of a volume to one user, before the container that uses them starts.

use std::{collections::HashMap, time::Duration};

use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig, Mount, MountType},
};
use podnest_core::{Error, Result, VolumeOwner};
use tokio::time::timeout;

use super::{
    apart::{KEPT, forget},
    beside::{Helper, IMAGE, run_to_end},
};

/// The folder itself is last. If this is broken off, the next start sees that and does it again.
/// Otherwise a start only looks at the folder, however many files there are. `-h` never follows a
/// link.
const GIVE: &str = r#"[ "$(stat -c %u:%g "$1")" = "$2" ] && exit 0
find "$1" -mindepth 1 -maxdepth 1 -exec chown -R -h "$2" {} + && chown "$2" "$1""#;
/// For many millions of files.
const LONGEST: Duration = Duration::from_secs(30 * 60);
const MB: i64 = 1024 * 1024;

/// Needs `IMAGE`, and the volume must be there already.
pub async fn give(docker: &Docker, wanted: &VolumeOwner) -> Result<()> {
    let name = format!("podnest-owner-{}", wanted.volume);
    // Left behind by a crash.
    forget(docker, &name).await?;
    let to = format!("{}:{}", wanted.user, wanted.group);
    let body = ContainerCreateBody {
        image: Some(IMAGE.into()),
        entrypoint: Some(["sh", "-c", GIVE, "owner", KEPT, &to].map(String::from).into()),
        user: Some("0:0".into()),
        labels: Some(HashMap::from([("dev.podnest.part".into(), "owner".into())])),
        host_config: Some(HostConfig {
            network_mode: Some("none".into()),
            mounts: Some(vec![Mount {
                typ: Some(MountType::VOLUME),
                source: Some(wanted.volume.clone()),
                target: Some(KEPT.into()),
                ..Default::default()
            }]),
            readonly_rootfs: Some(true),
            memory: Some(64 * MB),
            memory_swap: Some(64 * MB),
            pids_limit: Some(32),
            cap_drop: Some(vec!["ALL".into()]),
            // The second one is for folders that only their owner may open.
            cap_add: Some(vec!["CHOWN".into(), "DAC_OVERRIDE".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let helper = Helper::new(docker, name);
    let result = timeout(LONGEST, run_to_end(&helper, body)).await;
    helper.end().await;
    let failed = |why: &str| {
        Error::conflict(format!("The files of a volume could not be given to {to}: {why}"))
    };
    let done = result.map_err(|_| failed("it took longer than 30 minutes."))??;
    if done.exit_code == 0 {
        return Ok(());
    }
    // One line for each file otherwise.
    let said = String::from_utf8_lossy(&done.err);
    Err(failed(said.lines().next().unwrap_or("Docker does not say why.")))
}
