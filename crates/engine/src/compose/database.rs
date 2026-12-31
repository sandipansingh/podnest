//! A database that a project brings itself, for its backups.

use podnest_actions::areas::services::Found;
use podnest_core::{ContainerSpec, Error, Extras, Result};
use podnest_integrations::databases::Inside;

use super::{find, plan::container_name, prepare::own_image, version::Version};
use crate::Engine;

pub(crate) struct ProjectDatabase {
    pub kind: Inside,
    pub container: String,
    /// An empty one from the same image, which knows nothing of the project. The caller gives it a
    /// name and its settings.
    pub empty: ContainerSpec,
}

/// The database with this name in the live version of a project.
pub(crate) async fn database(
    engine: &Engine,
    service_id: &str,
    name: &str,
) -> Result<ProjectDatabase> {
    let found = Found::find(engine.cx.db.read(), service_id).await?;
    let live = found.service.live_deploy_id.as_ref();
    let live = live.ok_or_else(|| Error::conflict("This project does not run yet."))?;
    let version = Version::open(engine, &found, &find(engine, live).await?)?;
    let mut known = version.project.databases().into_iter();
    let known = known.find(|(own, _)| own == name && !version.settings.swarm);
    let service = version.project.services.get(name);
    let (Some((_, kind)), Some(service)) = (known, service) else {
        return Err(Error::conflict(format!(
            "{} has no database named {name} any more that Podnest knows how to copy.",
            found.service.name
        )));
    };
    Ok(ProjectDatabase {
        kind,
        container: container_name(service_id, name),
        empty: ContainerSpec {
            image: own_image(service_id, &version.id, name),
            // It can change how the database works, such as whether names of tables are the same in
            // small letters.
            command: service.command.clone(),
            environment_id: found.service.environment_id.clone(),
            offline: true,
            memory_mb: service.memory_mb.unwrap_or(version.settings.memory_mb),
            restart: true,
            extras: Extras { shm_bytes: service.shm_bytes, ..Default::default() },
            ..Default::default()
        },
    })
}
