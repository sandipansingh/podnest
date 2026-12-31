//! Gives an environment another network, from the ranges that only reach the internet.
//!
//! The containers go on running. They leave the old network, it is made again under the same name,
//! and they join it. That takes about a second, in which they do not reach each other.

use std::{collections::BTreeMap, time::Duration};

use anyhow::anyhow;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{EndpointSettings, NetworkConnectRequest, NetworkDisconnectRequest},
    query_parameters::{InspectNetworkOptions, ListContainersOptionsBuilder},
};
use podnest_actions::{
    areas::servers::{OFFLINE, WAITING},
    instance_team,
};
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{environments, servers, service_servers, services, settings},
    kinds::ServiceKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    values::Json,
};
use serde_json::json;
use tokio::{sync::OwnedMutexGuard, time::timeout};

use crate::{
    Engine, compose, databases,
    network::{Reach, network_name, next_subnet},
};

/// The setting with how the containers were joined to a network that is being made again, followed
/// by the ID of the environment. It is only there meanwhile, for the next try after a crash.
const KEY: &str = "team_move_network:";
/// More ranges than this are never in use by others.
const MOST_TRIES: usize = 256;
/// So often the old network is taken away, if something joins it in between.
const TRIES: usize = 5;
/// So many ranges are tried, if something takes one after it was found to be free.
const ROUNDS: usize = 3;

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

/// So long at most for waiting until nobody works on a service of the environment.
const WAIT: Duration = Duration::from_secs(5 * 60);
/// So long at most for asking all servers, while everything still runs as before.
const LOOK: Duration = Duration::from_secs(2 * 60);
/// So long at most for the change itself, and so long for each server to go back after a failure.
const CHANGE: Duration = Duration::from_secs(2 * 60);
const BACK: Duration = Duration::from_secs(60);

type Servers = Vec<(String, Docker)>;

pub(super) async fn renew(engine: &Engine, environment: &environments::Model) -> Result<()> {
    let db = engine.cx.db.read();
    let all = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&environment.id))
        .order_by_asc(services::Column::Id)
        .all(db)
        .await?;
    let _held = within(WAIT, hold(&all)).await?;
    let ids: Vec<_> = all.into_iter().map(|one| one.id).collect();

    for _ in 1..ROUNDS {
        if change(engine, environment, &ids).await? {
            return Ok(());
        }
    }
    match change(engine, environment, &ids).await? {
        true => Ok(()),
        false => Err(Error::conflict(
            "Other programs on the server take each free address range. Prepare the project again.",
        )),
    }
}

/// `false` if something else on a server took the new range just now. Everything is back in the old
/// one then, as after every error.
async fn change(
    engine: &Engine,
    environment: &environments::Model,
    ids: &[String],
) -> Result<bool> {
    let look = async {
        let there = servers_of(engine, ids).await?;
        let mut joined = read(engine, &environment.id).await?;
        for (server_id, docker) in &there {
            let now = ends(docker, &network_name(&environment.id)).await?;
            joined.entry(server_id.clone()).or_default().extend(now);
        }
        let subnet = free_range(engine, &environment.id, &there).await?;
        Ok((there, joined, subnet))
    };
    let (there, mut joined, subnet) = within(LOOK, look).await?;
    save(engine, &environment.id, &joined).await?;

    let change = async {
        for server in &there {
            again(
                engine,
                server,
                &environment.id,
                &subnet,
                joined.entry(server.0.clone()).or_default(),
            )
            .await?;
        }
        Ok(())
    };
    let mut taken = false;
    let changed = match within(CHANGE, async { Ok(change.await) }).await {
        Ok(Ok(())) => finish(engine, &environment.id, &subnet).await,
        Ok(Err(error)) => {
            taken = matches!(error, Error::Conflict { .. });
            Err(error)
        }
        Err(error) => Err(error),
    };
    let Err(error) = changed else { return Ok(true) };
    // Nothing may stay without a network, and the range has to be the one in the row.
    let old = environment.network_subnet.as_deref().unwrap_or(&subnet);
    let mut all_back = true;
    for server in &there {
        let back = back(
            engine,
            server,
            &environment.id,
            [old, &*subnet],
            joined.entry(server.0.clone()).or_default(),
        );
        if let Err(error) = within(BACK, back).await {
            all_back = false;
            tracing::error!(?error, server = server.0, "an environment has lost its network");
        }
    }
    if all_back {
        let tx = engine.cx.db.begin_write().await?;
        delete_note(&tx, &environment.id).await?;
        tx.commit().await?;
    }
    if taken && all_back { Ok(false) } else { Err(error) }
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work).await.unwrap_or_else(|_| {
        Err(Error::conflict(
            "Podnest could not finish the new network in time, because a server or a service is \
             busy. Prepare the project again in some minutes.",
        ))
    })
}

/// So that nothing starts or stops meanwhile. Always in the same order, so that two never wait for
/// each other. Databases have a lock of their own.
async fn hold(services: &[services::Model]) -> Result<Vec<OwnedMutexGuard<()>>> {
    let mut held = Vec::new();
    for service in services {
        held.push(compose::lock_soon(&service.id).await?);
    }
    for service in services.iter().filter(|one| one.kind == ServiceKind::Database) {
        held.push(databases::hold(&service.id).await);
    }
    Ok(held)
}

/// Where the network can be. Never a server of another team, which could answer anything or
/// nothing: the project cannot use it.
async fn servers_of(engine: &Engine, services: &[String]) -> Result<Servers> {
    let db = engine.cx.db.read();
    let first = instance_team(db).await.ok();
    let mut there = Vec::new();
    for server in servers::Entity::find().all(db).await? {
        let needed = is_on(engine, &server.id, services).await?;
        let own = server.team_id.is_none() || server.team_id == first;
        // One that is away keeps its old network. If something of this project were there, the
        // job would fail here.
        let away = [OFFLINE, WAITING].contains(&&*server.status);
        if needed || (own && !away) {
            let [docker, _] = engine.host(&server.id).await?.for_sandboxes().await?;
            there.push((server.id, docker));
        }
    }
    Ok(there)
}

async fn finish(engine: &Engine, environment_id: &str, subnet: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let row = environments::ActiveModel {
        id: Set(environment_id.to_owned()),
        network_subnet: Set(Some(subnet.to_owned())),
        ..Default::default()
    };
    row.update(&*tx).await?;
    delete_note(&tx, environment_id).await?;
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

/// Takes everything out of the old network, makes it again, and puts everything back. `ends` also
/// gets what joined meanwhile, so that it is known if this is cut off.
async fn again(
    engine: &Engine,
    (server_id, docker): &(String, Docker),
    environment_id: &str,
    subnet: &str,
    ends: &mut BTreeMap<String, End>,
) -> Result<()> {
    let name = network_name(environment_id);
    if ends.is_empty() && !has(docker, &name).await? {
        return Ok(());
    }
    let mut tries = 0;
    // Something that does not know of the locks can join in between, or make the old network again.
    while let Err(error) = replace(engine, (server_id, docker), environment_id, subnet, ends).await
    {
        tries += 1;
        if tries == TRIES {
            join(docker, &name, ends).await.ok();
            return Err(error);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    join(docker, &name, ends).await
}

async fn replace(
    engine: &Engine,
    (server_id, docker): (&str, &Docker),
    environment_id: &str,
    subnet: &str,
    ends: &mut BTreeMap<String, End>,
) -> Result<()> {
    let name = network_name(environment_id);
    // What joined since the list was made is not lost either.
    let now = self::ends(docker, &name).await?;
    for (container, end) in now {
        let leave = NetworkDisconnectRequest { container: container.clone(), force: Some(true) };
        ends.entry(container).or_insert(end);
        match docker.disconnect_network(&name, leave).await {
            // It is gone, or it left by itself. If not, the next step fails.
            Err(error) if !is_missing(&error) => {
                tracing::debug!(?error, "a container did not leave {name}");
            }
            _ => {}
        }
    }
    match docker.remove_network(&name).await {
        Err(error) if !is_missing(&error) => return Err(explain(error, &name)),
        _ => {}
    }
    engine.host(server_id).await?.ensure_network(environment_id, subnet).await
}

/// Puts containers into the network that is there. Those that are in it stay as they are.
async fn join(docker: &Docker, name: &str, ends: &BTreeMap<String, End>) -> Result<()> {
    let there = self::ends(docker, name).await?;
    let mut failed = None;
    for (container, end) in ends.iter().filter(|(id, _)| !there.contains_key(*id)) {
        let join = NetworkConnectRequest {
            container: container.clone(),
            endpoint_config: Some(EndpointSettings {
                aliases: Some(end.aliases.clone()),
                links: Some(end.links.clone()),
                gw_priority: end.priority,
                ..Default::default()
            }),
        };
        if let Err(error) = docker.connect_network(name, join).await {
            // It was removed meanwhile. One that cannot join does not keep the others outside.
            if !is_missing(&error) || !has(docker, name).await? {
                failed = Some(explain(error, name));
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// After a failure: the network with its old range, or any network rather than none.
async fn back(
    engine: &Engine,
    server: &(String, Docker),
    environment_id: &str,
    ranges: [&str; 2],
    ends: &mut BTreeMap<String, End>,
) -> Result<()> {
    let [old, new] = ranges;
    let Err(error) = again(engine, server, environment_id, old, ends).await else { return Ok(()) };
    let (name, host) = (network_name(environment_id), engine.host(&server.0).await?);
    if !has(&server.1, &name).await? && host.ensure_network(environment_id, old).await.is_err() {
        host.ensure_network(environment_id, new).await?;
    }
    join(&server.1, &name, ends).await?;
    Err(error)
}

/// A range that is free in Podnest and on each of these servers. It is tried before anything is
/// taken apart.
async fn free_range(
    engine: &Engine,
    environment_id: &str,
    servers: &[(String, Docker)],
) -> Result<String> {
    // Always the same name, so that one that a crash left behind is taken away here.
    let probe = format!("{environment_id}-probe");
    for (_, docker) in servers {
        docker.remove_network(&network_name(&probe)).await.ok();
    }
    let rows = environments::Entity::find()
        .filter(environments::Column::NetworkSubnet.is_not_null())
        .all(engine.cx.db.read())
        .await?;
    let mut taken: Vec<_> = rows.into_iter().filter_map(|row| row.network_subnet).collect();
    'ranges: for _ in 0..MOST_TRIES {
        let subnet = next_subnet(&taken, Reach::Internet)?;
        for (server_id, docker) in servers {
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
    delete_note(&tx, environment_id).await?;
    let row = settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(json!(joined)))),
        ..Default::default()
    };
    settings::Entity::insert(row).exec_without_returning(&*tx).await?;
    tx.commit().await
}

async fn delete_note(tx: &WriteTx, environment_id: &str) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(format!("{KEY}{environment_id}")))
        .exec(&**tx)
        .await?;
    Ok(())
}
