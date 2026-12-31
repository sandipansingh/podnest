//! What is on a server. Only what Podnest made for apps: its own parts and everything else on the
//! server are left out.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use bollard::query_parameters::{ListContainersOptionsBuilder, ListImagesOptions};
use serde::{Deserialize, Serialize};

use super::{Inside, Inspect, Refusal, docker_error};
use crate::{
    compose::COMPOSE,
    deploy::SERVICE,
    host::{ENVIRONMENT, MANAGED},
};

/// The images that Podnest builds are named `podnest-app/<service>:<deploy>`.
const APP_IMAGE: &str = "podnest-app/";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContainerInfo {
    pub id: String,
    pub name: String,
    pub image: String,
    pub running: bool,
    /// In Docker's words, such as "Up 3 hours".
    pub status: String,
    pub environment_id: String,
    pub service_id: Option<String>,
    /// What the Compose file calls it.
    pub compose_name: Option<String>,
    /// In milliseconds.
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageInfo {
    pub id: String,
    pub names: Vec<String>,
    pub size_bytes: i64,
    pub created_at: i64,
    /// The environments of the containers that use it.
    /// Each with the names that its containers use.
    pub environments: BTreeMap<String, BTreeSet<String>>,
    /// The services it was built for.
    pub service_ids: BTreeSet<String>,
}

impl Inside {
    /// Each with the ID of its image.
    async fn containers(&self) -> Result<Vec<(String, ContainerInfo)>, Refusal> {
        let ours = HashMap::from([("label", vec![format!("{MANAGED}=true")])]);
        let options = ListContainersOptionsBuilder::default().all(true).filters(&ours).build();
        let all = self.docker.list_containers(Some(options)).await.map_err(docker_error)?;
        let info = all.into_iter().filter_map(|container| {
            let mut labels = container.labels.unwrap_or_default();
            let name = container.names.unwrap_or_default().into_iter().next().unwrap_or_default();
            let info = ContainerInfo {
                environment_id: labels.remove(ENVIRONMENT)?,
                service_id: labels.remove(SERVICE),
                compose_name: labels.remove(COMPOSE),
                id: container.id?,
                name: name.trim_start_matches('/').to_owned(),
                image: container.image.unwrap_or_default(),
                running: container.state.is_some_and(|state| state.to_string() == "running"),
                status: container.status.unwrap_or_default(),
                created_at: container.created.unwrap_or_default() * 1000,
            };
            Some((container.image_id.unwrap_or_default(), info))
        });
        Ok(info.collect())
    }
}

pub async fn containers(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
) -> Result<Json<Vec<ContainerInfo>>, Refusal> {
    let inside = inspect.servers.host(&server).await?.inside().await?;
    Ok(Json(inside.containers().await?.into_iter().map(|(_, container)| container).collect()))
}

/// Only images that were built for a service or that a container of Podnest's uses.
pub async fn images(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
) -> Result<Json<Vec<ImageInfo>>, Refusal> {
    let inside = inspect.servers.host(&server).await?.inside().await?;
    let mut used = BTreeMap::<String, BTreeMap<String, BTreeSet<String>>>::new();
    for (image, container) in inside.containers().await? {
        let environment = used.entry(image).or_default().entry(container.environment_id);
        environment.or_default().insert(container.image);
    }
    let images =
        inside.docker.list_images(None::<ListImagesOptions>).await.map_err(docker_error)?;
    let images = images.into_iter().map(|image| ImageInfo {
        environments: used.remove(&image.id).unwrap_or_default(),
        service_ids: image.repo_tags.iter().filter_map(|name| service_of(name)).collect(),
        id: image.id,
        names: image.repo_tags,
        size_bytes: image.size,
        created_at: image.created * 1000,
    });
    let ours = |image: &ImageInfo| !image.environments.is_empty() || !image.service_ids.is_empty();
    Ok(Json(images.filter(ours).collect()))
}

fn service_of(image: &str) -> Option<String> {
    Some(image.strip_prefix(APP_IMAGE)?.split_once(':')?.0.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_image_names_its_service() {
        assert_eq!(service_of("podnest-app/svc_1:dep_1").as_deref(), Some("svc_1"));
        assert_eq!(service_of("postgres:17"), None);
        assert_eq!(service_of("example.com/podnest-app/svc_1:x"), None);
    }
}
