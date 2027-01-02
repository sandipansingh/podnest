//! What holds the data of a project: its volumes, and the databases that it brings itself.

use std::collections::BTreeMap;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_core::{Result, Secret};
use podnest_db::{
    entities::{deploys, services},
    sea_orm::{ConnectionTrait, EntityTrait},
};
use podnest_integrations::databases::Inside;

use super::{Project, StackSettings, file::From};
use crate::{Cx, areas::deploys::open_env};

impl Project {
    /// The databases in the file, by the names of their services. One that is built from a Dockerfile
    /// is left out, because nobody knows what is in it.
    pub fn databases(&self) -> Vec<(String, Inside)> {
        let known = self.services.iter().filter(|(_, service)| service.build.is_none());
        known
            .filter_map(|(name, service)| {
                Some((name.clone(), Inside::of_image(service.image.as_deref()?)?))
            })
            .collect()
    }
}

/// A volume in the live version of a project, and a service that uses it.
pub struct UsedVolume {
    pub name: String,
    pub service: String,
    /// Where the service sees it.
    pub path: String,
    pub read_only: bool,
}

/// Every use of a volume in the live version of a project, by the volume's name. Empty before the
/// first version is live, because then there are none.
pub async fn volumes_in(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Vec<UsedVolume>> {
    let Some((_, project)) = live_project(cx, db, service).await? else { return Ok(Vec::new()) };
    let mut all = Vec::new();
    for (service, part) in project.services {
        for mount in part.mounts {
            let From::Volume(name) = mount.from else { continue };
            let (path, read_only) = (mount.target, mount.read_only);
            all.push(UsedVolume { name, service: service.clone(), path, read_only });
        }
    }
    all.sort_by(|a, b| (&a.name, &a.service, &a.path).cmp(&(&b.name, &b.service, &b.path)));
    Ok(all)
}

/// The databases in the live version of a project that Podnest can copy while they run.
pub async fn databases_in(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Vec<(String, Inside)>> {
    let live = live_project(cx, db, service).await?;
    // A swarm chooses the server and the name of each container.
    let live = live.filter(|(settings, _)| !settings.swarm);
    Ok(live.map(|(_, project)| project.databases()).unwrap_or_default())
}

async fn live_project(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Option<(StackSettings, Project)>> {
    let Some(live) = &service.live_deploy_id else { return Ok(None) };
    let Some(live) = deploys::Entity::find_by_id(live).one(db).await? else { return Ok(None) };
    let settings = StackSettings::read(&live.settings.0)?;
    let content = settings.open(cx, &service.id)?;
    // An image can have its version in a variable.
    let own: BTreeMap<String, Secret> =
        open_env(cx, &live)?.into_iter().map(|(name, value)| (name, value.value)).collect();
    let mut env = match (content.files.get(".env"), content.raw.get(".env")) {
        (Some(text), _) => settings.read_env_file(text.expose(), &own)?,
        (None, Some(text)) => {
            let bytes = BASE64_STANDARD.decode(text.expose()).unwrap_or_default();
            settings.read_env_file(&String::from_utf8_lossy(&bytes), &own)?
        }
        _ => BTreeMap::new(),
    };
    env.extend(own);
    let get = |name: &str| {
        env.get(name).filter(|_| settings.reads(name)).map(|value| value.expose().to_owned())
    };
    let project = Project::read(content.compose.expose(), &get);
    // A file that cannot be read did not become live.
    let Ok(mut project) = project else { return Ok(None) };
    if !settings.own_volumes {
        project.share_volumes();
    }
    Ok(Some((settings, project)))
}
