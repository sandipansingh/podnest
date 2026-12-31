//! Room on the disk. Only two things go: the build cache in BuildKit, and the images of deploys
//! that failed. The images of all versions that a rollback can use stay.

use std::collections::HashMap;

use bollard::{Docker, query_parameters::ListImagesOptionsBuilder};
use podnest_actions::LOCAL_SERVER;
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::deploys,
    kinds::DeployState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::docker;
use crate::{Engine, host::DiskSpace};

/// The names of the images that Podnest builds: `podnest-app/<service>:<deploy>`.
const IMAGES: &str = "podnest-app/";
/// Databases take only so many values in one question.
const AT_ONCE: usize = 500;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

pub async fn fix(engine: &Engine) -> Result<()> {
    let host = engine.host(LOCAL_SERVER).await?;
    let before = host.disk().await?;
    // Somebody may have made room since the fix was asked for.
    if !before.is_full() {
        return Ok(());
    }
    free_space(engine).await?;
    enough(before, host.disk().await?)
}

/// Deletes what nobody needs, also when there is room.
#[doc(hidden)]
pub async fn free_space(engine: &Engine) -> Result<()> {
    // The images first, because BuildKit needs a little room to start.
    remove_failed(engine, &docker()?).await?;
    engine.builder.clear_cache().await
}

async fn remove_failed(engine: &Engine, docker: &Docker) -> Result<()> {
    let ours = HashMap::from([("reference", vec![format!("{IMAGES}*")])]);
    let options = ListImagesOptionsBuilder::default().filters(&ours).build();
    let images = docker.list_images(Some(options)).await.internal()?;
    let names: Vec<String> = images.into_iter().flat_map(|image| image.repo_tags).collect();
    // The deploy decides, not the image. One without a deploy stays: the database may be an older
    // copy, or another install may use the same Docker.
    let by_deploy: HashMap<&str, &str> = names
        .iter()
        .filter_map(|name| Some((name.strip_prefix(IMAGES)?.split_once(':')?.1, name.as_str())))
        .collect();
    let ids: Vec<&str> = by_deploy.keys().copied().collect();
    let host = engine.host(LOCAL_SERVER).await?;
    for ids in ids.chunks(AT_ONCE) {
        let failed = deploys::Entity::find()
            .filter(deploys::Column::Id.is_in(ids.iter().copied()))
            .filter(deploys::Column::State.is_in([DeployState::Failed, DeployState::Canceled]))
            .all(engine.cx.db.read())
            .await?;
        for deploy in failed {
            let name = by_deploy[&*deploy.id];
            if name != format!("{IMAGES}{}:{}", deploy.service_id, deploy.id) {
                continue;
            }
            // Docker refuses if a container still uses it, and the others can go anyway.
            if let Err(error) = host.remove_image(name).await {
                tracing::warn!("the image {name} could not be deleted: {error}");
            }
        }
    }
    Ok(())
}

fn enough(before: DiskSpace, after: DiskSpace) -> Result<()> {
    if !after.is_full() {
        return Ok(());
    }
    let freed = after.free_bytes.saturating_sub(before.free_bytes) as f64 / GB;
    Err(Error::conflict(format!(
        "Podnest freed {freed:.1} GB, but only {:.1} GB is free now, and builds need 2 GB. Delete \
         what you no longer need, or give the server a larger disk.",
        after.free_bytes as f64 / GB
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_that_is_still_full_is_not_called_fixed() {
        let disk = |free: f64| DiskSpace {
            total_bytes: (40.0 * GB) as u64,
            free_bytes: (free * GB) as u64,
        };
        assert!(enough(disk(0.5), disk(3.0)).is_ok());
        let error = enough(disk(0.5), disk(1.5)).unwrap_err().public_message();
        assert!(error.contains("freed 1.0 GB") && error.contains("only 1.5 GB"), "{error}");
        // Something else may have filled it even more.
        assert!(enough(disk(1.5), disk(0.5)).unwrap_err().public_message().contains("0.0 GB"));
    }
}
