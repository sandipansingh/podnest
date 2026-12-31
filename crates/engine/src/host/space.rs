//! How much disk space the containers and volumes of an app take. Docker can say it for a container,
//! but for volumes only for all of them at once, which would read the files of every team.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig, Mount, MountType, MountVolumeOptions},
    query_parameters::{ListContainersOptionsBuilder, ListVolumesOptionsBuilder},
};
use podnest_core::{Error, OrInternal, Result, new_id};
use tokio::time::timeout;

use super::{
    ENVIRONMENT, MANAGED,
    beside::{Helper, IMAGE, remove, run_to_end},
};
use crate::deploy::SERVICE;

const MB: i64 = 1024 * 1024;
const HALF_A_CPU: i64 = 500_000_000;
/// Counting many small files keeps the disk busy for everybody, so it ends then.
pub const LONGEST: Duration = Duration::from_secs(2 * 60);
/// Docker may need a moment to make the container and to remove it.
const SPARE: Duration = Duration::from_secs(20);

/// Whose space it is.
#[derive(Clone, Copy, Debug)]
pub struct SpaceOf<'a> {
    pub service_id: &'a str,
    pub environment_id: &'a str,
    /// The Docker names of its volumes.
    pub volumes: &'a [String],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceUsed {
    /// What its containers wrote, outside of all volumes. Images and logs are not in it.
    pub container_bytes: u64,
    /// By Docker name, without those that were not made yet.
    pub volumes: BTreeMap<String, u64>,
}

fn too_slow() -> Error {
    Error::conflict("The app has so many files that counting them takes too long.")
}

/// `docker` must wait longer than `LONGEST` for an answer. Needs `IMAGE`.
pub async fn measure(docker: &Docker, of: SpaceOf<'_>) -> Result<SpaceUsed> {
    let container_bytes = timeout(LONGEST, written(docker, of.service_id));
    let container_bytes = container_bytes.await.map_err(|_| too_slow())??;
    let volumes = sizes(docker, &of).await?;
    Ok(SpaceUsed { container_bytes, volumes })
}

/// Docker only counts for the containers it lists.
async fn written(docker: &Docker, service_id: &str) -> Result<u64> {
    let labels = vec![format!("{MANAGED}=true"), format!("{SERVICE}={service_id}")];
    let options = ListContainersOptionsBuilder::default()
        .all(true)
        .size(true)
        .filters(&HashMap::from([("label", labels)]))
        .build();
    let found = docker.list_containers(Some(options)).await.internal()?;
    let sizes = found.iter().map(|one| one.size_rw.unwrap_or_default().max(0) as u64);
    Ok(sizes.fold(0, u64::saturating_add))
}

async fn sizes(docker: &Docker, of: &SpaceOf<'_>) -> Result<BTreeMap<String, u64>> {
    // Docker would make one that is not there.
    let labels = vec![format!("{MANAGED}=true"), format!("{ENVIRONMENT}={}", of.environment_id)];
    let options =
        ListVolumesOptionsBuilder::default().filters(&HashMap::from([("label", labels)])).build();
    let there = docker.list_volumes(Some(options)).await.internal()?.volumes.unwrap_or_default();
    // One with options can be any folder of the server under another name.
    let plain = there.into_iter().filter(|one| one.driver == "local" && one.options.is_empty());
    let names: Vec<String> =
        plain.map(|one| one.name).filter(|name| of.volumes.contains(name)).collect();
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mount = |(n, name): (usize, &String)| Mount {
        typ: Some(MountType::VOLUME),
        source: Some(name.clone()),
        target: Some(format!("/v/{n}")),
        read_only: Some(true),
        volume_options: Some(MountVolumeOptions { no_copy: Some(true), ..Default::default() }),
        ..Default::default()
    };
    // It prints only the paths it was asked for, never a name that the app chose. `ionice` and `nice`
    // let everything else go first.
    let seconds = LONGEST.as_secs().to_string();
    let command = ["timeout", "-s", "KILL", &seconds, "ionice", "-c", "3", "nice", "-n", "19"];
    let command = command.into_iter().chain(["du", "-skx"]).map(str::to_owned);
    let body = ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(command.chain((0..names.len()).map(|n| format!("/v/{n}"))).collect()),
        user: Some("0:0".into()),
        labels: Some(HashMap::from([("dev.podnest.part".into(), "space".into())])),
        host_config: Some(HostConfig {
            network_mode: Some("none".into()),
            readonly_rootfs: Some(true),
            mounts: Some(names.iter().enumerate().map(mount).collect()),
            memory: Some(64 * MB),
            memory_swap: Some(64 * MB),
            pids_limit: Some(32),
            nano_cpus: Some(HALF_A_CPU),
            cap_drop: Some(vec!["ALL".into()]),
            // The files can belong to any user. Never DAC_READ_SEARCH, see `apart`.
            cap_add: Some(vec!["DAC_OVERRIDE".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let start = format!("podnest-space-{}-", of.service_id);
    // Left behind by a crash.
    let mine = HashMap::from([("name", vec![start.as_str()])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&mine).build();
    for old in docker.list_containers(Some(options)).await.internal()? {
        remove(docker, old.id.as_deref().unwrap_or_default()).await;
    }
    let helper = Helper { docker: docker.clone(), name: new_id(&start) };
    let output = timeout(LONGEST + SPARE, run_to_end(&helper, body)).await;
    helper.end().await;
    let output = output.map_err(|_| too_slow())??;
    // Files that go away while it counts make it end with 1, and the sum is still right.
    if output.exit_code > 1 {
        return Err(match output.exit_code {
            code if code >= 128 => too_slow(),
            code => anyhow!("du ended with {code}").into(),
        });
    }
    read(&String::from_utf8_lossy(&output.out), names).internal()
}

/// The answer of `du -sk`, one line for each volume.
fn read(text: &str, names: Vec<String>) -> anyhow::Result<BTreeMap<String, u64>> {
    let kilobytes: HashMap<&str, u64> = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(size, path)| Some((path, size.parse().ok()?)))
        .collect();
    let size = |(n, name): (usize, String)| {
        let size = kilobytes.get(&*format!("/v/{n}")).context("du left out a volume")?;
        Ok((name, size.saturating_mul(1024)))
    };
    names.into_iter().enumerate().map(size).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_without_a_size_is_never_taken_for_an_empty_one() {
        let names = || vec!["a".to_owned(), "b".to_owned()];
        let sizes = read("12\t/v/0\n3\t/v/1\n", names()).unwrap();
        assert_eq!(sizes, BTreeMap::from([("a".into(), 12 * 1024), ("b".into(), 3 * 1024)]));
        assert!(read("12\t/v/0\n", names()).is_err());
        assert!(read("", names()).is_err());
    }
}
