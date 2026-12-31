//! What is on a server. Only what Podnest made for apps: its own parts and everything else on the
//! server are left out.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use bollard::query_parameters::{ListContainersOptionsBuilder, ListImagesOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Inside, Inspect, Refusal, docker_error, raw};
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VolumeInfo {
    pub name: String,
    pub environment_id: String,
    /// Empty if Docker does not know.
    pub size_bytes: Option<i64>,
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

/// Takes a while on a server with many files, because Docker counts them all.
pub async fn volumes(
    State(inspect): State<Inspect>,
    Path(server): Path<String>,
) -> Result<Json<Vec<VolumeInfo>>, Refusal> {
    let host = inspect.servers.host(&server).await?;
    let inside = host.inside().await?;
    let usage = raw::get(&inside.socket, "/system/df?type=volume&verbose=1").await?;
    Ok(Json(read_usage(&usage)))
}

fn read_usage(usage: &Value) -> Vec<VolumeInfo> {
    // Docker 29 moved the list.
    let lists = [&usage["VolumeUsage"]["Items"], &usage["Volumes"]];
    let list = lists.into_iter().find_map(Value::as_array);
    let info = |volume: &Value| {
        let label = |name: &str| volume["Labels"][name].as_str();
        (label(MANAGED)? == "true").then_some(())?;
        Some(VolumeInfo {
            name: volume["Name"].as_str()?.to_owned(),
            environment_id: label(ENVIRONMENT)?.to_owned(),
            // -1 means unknown.
            size_bytes: volume["UsageData"]["Size"].as_i64().filter(|size| *size >= 0),
        })
    };
    list.into_iter().flatten().filter_map(info).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sizes_are_read_from_old_and_new_versions_of_docker() {
        let volume = |managed: &str, size: i64| {
            json!({
                "Name": "vol_1",
                "Labels": { MANAGED: managed, ENVIRONMENT: "env_1" },
                "UsageData": { "Size": size },
            })
        };
        let items = json!([volume("true", 5), volume("no", 6), { "Name": "x", "Labels": null }]);
        for usage in [json!({ "Volumes": items }), json!({ "VolumeUsage": { "Items": items } })] {
            let read = read_usage(&usage);
            assert_eq!(read.len(), 1);
            assert_eq!((&*read[0].name, read[0].size_bytes), ("vol_1", Some(5)));
        }
        assert_eq!(read_usage(&json!({ "Volumes": [volume("true", -1)] }))[0].size_bytes, None);
        assert!(read_usage(&json!({ "VolumeUsage": {} })).is_empty());
    }

    #[test]
    fn an_app_image_names_its_service() {
        assert_eq!(service_of("podnest-app/svc_1:dep_1").as_deref(), Some("svc_1"));
        assert_eq!(service_of("postgres:17"), None);
        assert_eq!(service_of("example.com/podnest-app/svc_1:x"), None);
    }
}
