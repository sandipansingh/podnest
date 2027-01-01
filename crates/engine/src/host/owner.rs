//! Gives the files of a volume to one user, before the container that uses them starts.

use std::{collections::HashMap, time::Duration};

use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig, Mount, MountType},
};
use podnest_core::{Error, Result, VolumeOwner};
use tokio::time::{Instant, timeout_at};

use super::{
    apart::{KEPT, forget},
    beside::{Helper, IMAGE, run_to_end},
};

/// The folder itself is last. If this is broken off, the next start sees that and does it again.
/// Otherwise a start only looks at the folder, however many files there are. `-h` never follows a
/// link.
const GIVE: &str = r#"[ "$(stat -c %u:%g "$1")" = "$2" ] && exit 0
find "$1" -mindepth 1 -maxdepth 1 -exec chown -R -h "$2" {} + && chown "$2" "$1""#;
/// For many millions of files. All volumes of a start share it, because nothing else is deployed on the
/// server meanwhile.
const LONGEST: Duration = Duration::from_secs(30 * 60);
const MB: i64 = 1024 * 1024;

/// Needs `IMAGE`, and the volumes must be there already.
pub async fn give_all(docker: &Docker, owners: &[VolumeOwner]) -> Result<()> {
    let give = |wanted: &VolumeOwner, until| give(docker.clone(), wanted.clone(), until);
    one_after_another(owners, give).await
}

/// Each gets the same end, and not a new time of its own.
async fn one_after_another<F: Future<Output = Result<()>>>(
    owners: &[VolumeOwner],
    give: impl Fn(&VolumeOwner, Instant) -> F,
) -> Result<()> {
    let until = Instant::now() + LONGEST;
    for wanted in owners {
        give(wanted, until).await?;
    }
    Ok(())
}

async fn give(docker: Docker, wanted: VolumeOwner, until: Instant) -> Result<()> {
    let name = format!("podnest-owner-{}", wanted.volume);
    // Left behind by a crash.
    forget(&docker, &name).await?;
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
    let helper = Helper::new(&docker, name);
    let result = timeout_at(until, run_to_end(&helper, body)).await;
    helper.end().await;
    let failed = |why: &str| {
        Error::conflict(format!("The files of a volume could not be given to {to}: {why}"))
    };
    let done =
        result.map_err(|_| failed("all volumes together took longer than 30 minutes."))??;
    if done.exit_code == 0 {
        return Ok(());
    }
    // One line for each file otherwise.
    let said = String::from_utf8_lossy(&done.err);
    Err(failed(said.lines().next().unwrap_or("Docker does not say why.")))
}

#[cfg(test)]
mod tests {
    use tokio::time::sleep_until;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn all_volumes_of_a_start_share_one_limit() {
        let owner = |n| VolumeOwner { volume: format!("vol_{n}"), user: 1000, group: 1000 };
        let owners: Vec<_> = (0..20).map(owner).collect();
        let start = Instant::now();
        // Each needs 20 minutes.
        let slow = |_: &VolumeOwner, until: Instant| async move {
            let done = sleep_until(Instant::now() + Duration::from_secs(20 * 60));
            timeout_at(until, done).await.map_err(|_| Error::conflict("It took too long."))
        };
        one_after_another(&owners, slow).await.unwrap_err();
        assert_eq!(start.elapsed().as_secs(), LONGEST.as_secs());
    }
}
