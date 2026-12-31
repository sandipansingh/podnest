//! Gives an environment another network, from the ranges that only reach the internet.
//!
//! The containers go on running. They leave the old network, it is made again under the same name,
//! and they join it. That takes about a second, in which they do not reach each other.

use std::collections::BTreeMap;

use anyhow::anyhow;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{EndpointSettings, NetworkConnectRequest, NetworkDisconnectRequest},
    query_parameters::{InspectNetworkOptions, ListContainersOptionsBuilder},
};
use podnest_actions::areas::servers::{OFFLINE, WAITING};
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    entities::{environments, servers, service_servers, services, settings},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde_json::json;

use crate::{
    Engine, compose,
    network::{Reach, network_name, next_subnet},
};

/// The setting with how the containers were joined to a network that is being made again, followed
/// by the ID of the environment. It is only there meanwhile, for the next try after a crash.
const KEY: &str = "team_move_network:";
/// More ranges than this are never in use by others.
const MOST_TRIES: usize = 256;

/// How each container is joined: the other names it has, the names it has for others, and which
/// network its ports lead through.
/// By server, and then by the ID of the container.
type Joined = BTreeMap<String, BTreeMap<String, End>>;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct End {
    aliases: Vec<String>,
    /// As `name:other name`. In a Compose project each service finds the others by these.
    #[serde(default)]
    links: Vec<String>,
    priority: Option<i64>,
}

pub(super) async fn renew(engine: &Engine, environment: &environments::Model) -> Result<()> {
    let db = engine.cx.db.read();
    let all = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&environment.id))
        .all(db)
        .await?;
    // So that nothing starts or stops meanwhile. Always in the same order, so that two never wait
    // for each other.
    let mut ids: Vec<_> = all.into_iter().map(|one| one.id).collect();
    ids.sort();
    let mut held = Vec::new();
    for id in &ids {
        held.push(compose::lock_soon(id).await?);
    }

    let mut there = Vec::new();
    for server in servers::Entity::find().all(db).await? {
        // One that is away keeps its old network. If something of this project were there, the
        // job would fail here.
        let away = [OFFLINE, WAITING].contains(&&*server.status);
        let needed = is_on(engine, &server.id, &ids).await?;
        if away && !needed {
            continue;
        }
        let [docker, _] = engine.host(&server.id).await?.for_sandboxes().await?;
        there.push((server.id, docker));
    }

    let name = network_name(&environment.id);
    let mut joined = read(engine, &environment.id).await?;
    for (server_id, docker) in &there {
        let now = ends(docker, &name).await?;
        joined.entry(server_id.clone()).or_default().extend(now);
    }
    save(engine, &environment.id, &joined).await?;
    let subnet = free_range(engine, &there).await?;
    for (server_id, docker) in &there {
        let exists = has(docker, &name).await?;
        let ends = &joined[server_id];
        if !exists && ends.is_empty() {
            continue;
        }
        again(engine, (server_id, docker), &environment.id, &subnet, ends).await?;
    }

    let tx = engine.cx.db.begin_write().await?;
    let row = environments::ActiveModel {
        id: Set(environment.id.clone()),
        network_subnet: Set(Some(subnet)),
        ..Default::default()
    };
    row.update(&*tx).await?;
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(format!("{KEY}{}", environment.id)))
        .exec(&*tx)
        .await?;
    tx.commit().await
}

async fn is_on(engine: &Engine, server_id: &str, services: &[String]) -> Result<bool> {
    let db = engine.cx.db.read();
    let own = services::Entity::find()
        .filter(services::Column::Id.is_in(services))
        .filter(services::Column::ServerId.eq(server_id));
    let copy = service_servers::Entity::find()
        .filter(service_servers::Column::ServiceId.is_in(services))
        .filter(service_servers::Column::ServerId.eq(server_id));
    Ok(own.one(db).await?.is_some() || copy.one(db).await?.is_some())
}

/// Takes everything out of the old network, makes it again, and puts everything back.
async fn again(
    engine: &Engine,
    (server_id, docker): (&str, &Docker),
    environment_id: &str,
    subnet: &str,
    ends: &BTreeMap<String, End>,
) -> Result<()> {
    let name = network_name(environment_id);
    // What was joined since the list was made is in `now`, and is not lost either.
    let mut ends = ends.clone();
    ends.extend(self::ends(docker, &name).await?);
    for container in ends.keys() {
        let leave = NetworkDisconnectRequest { container: container.clone(), force: Some(true) };
        // It is in no network after an interrupted try, or gone.
        if let Err(error) = docker.disconnect_network(&name, leave).await
            && !is_missing(&error)
            && has_container(docker, &name, container).await?
        {
            return Err(explain(error, &name));
        }
    }
    match docker.remove_network(&name).await {
        Err(error) if !is_missing(&error) => return Err(explain(error, &name)),
        _ => {}
    }
    engine.host(server_id).await?.ensure_network(environment_id, subnet).await?;
    for (container, end) in &ends {
        let join = NetworkConnectRequest {
            container: container.clone(),
            endpoint_config: Some(EndpointSettings {
                aliases: Some(end.aliases.clone()),
                links: Some(end.links.clone()),
                gw_priority: end.priority,
                ..Default::default()
            }),
        };
        match docker.connect_network(&name, join).await {
            // It was removed meanwhile.
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(explain(error, &name)),
            Ok(()) => {}
        }
    }
    Ok(())
}

/// A range that is free in Podnest and on each of these servers. It is tried before anything is
/// taken apart.
async fn free_range(engine: &Engine, servers: &[(String, Docker)]) -> Result<String> {
    let rows = environments::Entity::find()
        .filter(environments::Column::NetworkSubnet.is_not_null())
        .all(engine.cx.db.read())
        .await?;
    let mut taken: Vec<_> = rows.into_iter().filter_map(|row| row.network_subnet).collect();
    'ranges: for _ in 0..MOST_TRIES {
        let subnet = next_subnet(&taken, Reach::Internet)?;
        for (server_id, docker) in servers {
            // The same as for an environment that does not exist.
            let probe = new_id("env");
            let host = engine.host(server_id).await?;
            let made = host.ensure_network(&probe, &subnet).await;
            docker.remove_network(&network_name(&probe)).await.ok();
            match made {
                Err(Error::Conflict { .. }) => {
                    taken.push(subnet);
                    continue 'ranges;
                }
                result => result?,
            }
        }
        return Ok(subnet);
    }
    Err(anyhow!("no free range for a new network").into())
}

/// All containers in a network, also those that are stopped, and Podnest's own Caddy.
async fn ends(docker: &Docker, name: &str) -> Result<BTreeMap<String, End>> {
    if !has(docker, name).await? {
        return Ok(BTreeMap::new());
    }
    let filters = std::collections::HashMap::from([("network", vec![name])]);
    let options = ListContainersOptionsBuilder::default().all(true).filters(&filters).build();
    let mut all = BTreeMap::new();
    for found in docker.list_containers(Some(options)).await.map_err(|one| explain(one, name))? {
        let Some(id) = found.id else { continue };
        let container = match docker.inspect_container(&id, None).await {
            Err(error) if is_missing(&error) => continue,
            result => result.map_err(|error| explain(error, name))?,
        };
        let networks = container.network_settings.and_then(|one| one.networks).unwrap_or_default();
        let Some(end) = networks.get(name) else { continue };
        let end = End {
            aliases: end.aliases.clone().unwrap_or_default(),
            links: end.links.clone().unwrap_or_default(),
            priority: end.gw_priority,
        };
        all.insert(id, end);
    }
    Ok(all)
}

async fn has(docker: &Docker, name: &str) -> Result<bool> {
    match docker.inspect_network(name, None::<InspectNetworkOptions>).await {
        Ok(_) => Ok(true),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(explain(error, name)),
    }
}

async fn has_container(docker: &Docker, name: &str, container: &str) -> Result<bool> {
    Ok(ends(docker, name).await?.contains_key(container))
}

fn is_missing(error: &DockerError) -> bool {
    matches!(error, DockerError::DockerResponseServerError { status_code: 404, .. })
}

fn explain(error: DockerError, name: &str) -> Error {
    Error::Internal(anyhow!(error).context(format!("making the network {name} again")))
}

async fn read(engine: &Engine, environment_id: &str) -> Result<Joined> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{KEY}{environment_id}")))
        .one(engine.cx.db.read())
        .await?;
    let Some(value) = row.and_then(|row| row.value) else { return Ok(Joined::new()) };
    serde_json::from_value(value.0).internal()
}

async fn save(engine: &Engine, environment_id: &str, joined: &Joined) -> Result<()> {
    let key = format!("{KEY}{environment_id}");
    let tx = engine.cx.db.begin_write().await?;
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&*tx).await?;
    let row = settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(json!(joined)))),
        ..Default::default()
    };
    settings::Entity::insert(row).exec_without_returning(&*tx).await?;
    tx.commit().await
}
