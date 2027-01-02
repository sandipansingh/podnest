//! The networks between Caddy and the apps. Somebody may have removed one by hand.
//!
//! Repair starts what is missing or stopped, but an app that runs without its network looks fine
//! to it.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Context;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{EndpointSettings, NetworkConnectRequest},
    query_parameters::ListContainersOptionsBuilder,
};
use podnest_actions::LOCAL_SERVER;
use podnest_core::{OrInternal, Result};
use podnest_db::{
    entities::{environments, jobs, services},
    kinds::{JobKind, JobState, ServiceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect},
};

use super::{Finding, bad, good, inspect};
use crate::{
    Engine,
    deploy::{DEPLOY, SERVICE},
    network::{self, network_name},
    sites::live,
};

const NAME: &str = "networks";
const DATABASES: &str = "databases";
const UNKNOWN: &str = "unknown_containers";
/// So many are named at once.
const MOST_NAMES: usize = 10;
const ROOM: &str = "network_room";
/// A person is told when fewer environments than this fit. There is room for about 500.
const FEW: usize = 50;

/// What is not connected.
#[derive(Default)]
struct Broken {
    /// The environments that Caddy cannot reach.
    caddy: BTreeSet<String>,
    /// Apps that run outside of their network.
    apps: Vec<App>,
}

struct App {
    /// The name of its container.
    deploy: String,
    slug: String,
    environment: String,
}

pub async fn look(engine: &Engine, docker: &Docker) -> Result<Finding> {
    let broken = find(engine, docker).await?;
    let environments: BTreeSet<&str> = broken
        .caddy
        .iter()
        .map(String::as_str)
        .chain(broken.apps.iter().map(|app| &*app.environment))
        .collect();
    Ok(match environments.len() {
        0 => good(NAME, "Caddy and the apps are connected."),
        count => bad(
            NAME,
            format!(
                "Apps that nobody can reach, because their network is gone or not connected. \
                 Environments with this problem: {count}."
            ),
            "Deploy the apps that do not answer again.",
            true,
        ),
    })
}

pub async fn fix(engine: &Engine, docker: &Docker) -> Result<()> {
    let broken = find(engine, docker).await?;
    let (host, caddy) = (engine.host(LOCAL_SERVER).await?, engine.caddy(LOCAL_SERVER).await?);
    let of_apps = broken.apps.iter().map(|app| &app.environment);
    for environment in broken.caddy.iter().chain(of_apps).collect::<BTreeSet<_>>() {
        network::ensure(&engine.cx.db, &*host, environment).await?;
        caddy.join(environment).await?;
    }
    for app in &broken.apps {
        let network = network_name(&app.environment);
        let request = NetworkConnectRequest {
            container: app.deploy.clone(),
            endpoint_config: Some(EndpointSettings {
                aliases: Some(vec![app.slug.clone()]),
                ..Default::default()
            }),
        };
        match docker.connect_network(&network, request).await {
            // A deploy or a person replaced the container meanwhile. The check afterwards tells.
            Err(DockerError::DockerResponseServerError { status_code: 404, .. }) => {}
            result => result
                .with_context(|| format!("connecting {} to {network}", app.deploy))
                .internal()?,
        }
    }
    Ok(())
}

/// Databases outside of their network. No fix touches a database, so a person must connect them.
pub async fn look_databases(engine: &Engine, docker: &Docker) -> Result<Finding> {
    let running = running(docker, SERVICE).await?;
    // Those of another install in the same Docker are not in the database.
    let ids = running.iter().map(|one| one.service.as_str());
    let known: HashMap<String, String> = services::Entity::find()
        .filter(services::Column::Id.is_in(ids))
        .filter(services::Column::Kind.eq(ServiceKind::Database))
        .all(engine.cx.db.read())
        .await?
        .into_iter()
        .map(|service| (service.id, network_name(&service.environment_id)))
        .collect();
    let commands: Vec<String> = running
        .iter()
        .filter_map(|one| Some((one, known.get(&one.service)?)))
        .filter(|(one, network)| !one.is_in(network))
        .map(|(one, network)| format!("\"docker network connect {network} {}\"", one.name))
        .collect();
    if commands.is_empty() {
        return Ok(good(DATABASES, "The databases are connected to their networks."));
    }
    let message = format!(
        "Databases that no app can reach, because they are not in their network: {}.",
        commands.len()
    );
    let by_hand = format!("On the server, run {}.", commands.join(" and "));
    Ok(bad(DATABASES, message, &by_hand, false))
}

/// Containers of Podnest whose app or database is not known here, such as those made before somebody
/// went back to an older copy of the database. They stay, because they belong to it again as soon as
/// the newer copy is back.
pub async fn look_unknown(engine: &Engine, docker: &Docker) -> Result<Finding> {
    let container = engine.caddy(LOCAL_SERVER).await?.container().to_owned();
    let caddy = inspect(docker, &container).await?;
    let networks = caddy.and_then(|caddy| caddy.network_settings?.networks).unwrap_or_default();
    // Others may belong to another install in the same Docker.
    let mut ours = containers(docker, SERVICE, true).await?;
    ours.retain(|one| one.networks.iter().any(|name| networks.contains_key(name)));
    let ids: HashSet<String> = ours.iter().map(|one| one.service.clone()).collect();
    let db = engine.cx.db.read();
    let known: HashSet<String> = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::Id.is_in(ids))
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let mut names: Vec<String> =
        ours.into_iter().filter(|one| !known.contains(&one.service)).map(|one| one.name).collect();
    if !names.is_empty() {
        // What just left the bin for good is removed in a moment.
        let job = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Purge))
            .filter(jobs::Column::ServerId.eq(LOCAL_SERVER))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
        if job.one(db).await?.is_some() {
            names.clear();
        }
    }
    names.sort();
    Ok(unknown(&names))
}

fn unknown(names: &[String]) -> Finding {
    if names.is_empty() {
        return good(UNKNOWN, "Every container of an app belongs to a project.");
    }
    let message = format!("Containers of Podnest that no project knows: {}.", names.len());
    let some = &names[..names.len().min(MOST_NAMES)];
    let rest = match names.len() - some.len() {
        0 => String::new(),
        _ => " The others are shown after that.".to_owned(),
    };
    let by_hand = format!(
        "If you went back to an older copy of Podnest's database, they belong to what was made \
         since. The command that \"podnest-admin back\" printed brings that back. If nobody needs \
         them, run \"docker rm -f {}\" on the server. Their volumes stay.{rest}",
        some.join(" ")
    );
    bad(UNKNOWN, message, &by_hand, false)
}

/// Whether new environments still get an address range.
pub async fn look_room(engine: &Engine) -> Result<Finding> {
    let taken: Vec<String> = environments::Entity::find()
        .select_only()
        .column(environments::Column::NetworkSubnet)
        .filter(environments::Column::NetworkSubnet.is_not_null())
        .into_tuple()
        .all(engine.cx.db.read())
        .await?;
    Ok(room(network::ranges_left(&taken)?))
}

fn room(left: usize) -> Finding {
    if left >= FEW {
        return good(ROOM, "There is room for more environments.");
    }
    let message = match left {
        0 => "New environments cannot start, because all address ranges are in use.".to_owned(),
        left => format!("The address ranges are running out. New environments that fit: {left}."),
    };
    bad(ROOM, message, network::MAKE_ROOM, false)
}

struct Running {
    name: String,
    /// The ID of its service.
    service: String,
    networks: HashSet<String>,
}

impl Running {
    fn is_in(&self, network: &str) -> bool {
        self.networks.contains(network)
    }
}

/// The containers with this label that run.
async fn running(docker: &Docker, label: &str) -> Result<Vec<Running>> {
    containers(docker, label, false).await
}

/// With `all` also those that are stopped.
async fn containers(docker: &Docker, label: &str, all: bool) -> Result<Vec<Running>> {
    let filters = HashMap::from([("label", vec![label])]);
    let options = ListContainersOptionsBuilder::default().all(all).filters(&filters).build();
    let found = docker.list_containers(Some(options)).await.internal()?;
    let found = found.into_iter().filter_map(|container| {
        let networks = container.network_settings.and_then(|settings| settings.networks);
        Some(Running {
            name: container.names?.first()?.trim_start_matches('/').to_owned(),
            service: container.labels?.remove(SERVICE)?,
            networks: networks.unwrap_or_default().into_keys().collect(),
        })
    });
    Ok(found.collect())
}

async fn find(engine: &Engine, docker: &Docker) -> Result<Broken> {
    let live = live(engine, LOCAL_SERVER).await?;
    let mut broken = Broken::default();
    let container = engine.caddy(LOCAL_SERVER).await?.container().to_owned();
    // Without Caddy, there is another finding.
    if let Some(caddy) = inspect(docker, &container).await? {
        let networks = caddy.network_settings.and_then(|settings| settings.networks);
        let networks = networks.unwrap_or_default();
        let missing = |id: &&String| !networks.contains_key(&network_name(id));
        broken.caddy =
            live.iter().map(|(s, _)| &s.environment_id).filter(missing).cloned().collect();
    }

    let running = running(docker, DEPLOY).await?;
    broken.apps = live
        .into_iter()
        .filter(|(service, deploy)| {
            let app = running.iter().find(|one| one.name == deploy.id);
            app.is_some_and(|app| !app.is_in(&network_name(&service.environment_id)))
        })
        .map(|(service, deploy)| App {
            deploy: deploy.id,
            slug: service.slug,
            environment: service.environment_id,
        })
        .collect();
    Ok(broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_of_unknown_containers_is_cut() {
        assert!(unknown(&[]).ok);
        let names: Vec<String> = (0..12).map(|number| format!("dep_{number}")).collect();
        let fix = |names| unknown(names).fix.unwrap();
        assert!(fix(&names).contains("dep_9\"") && fix(&names).contains("The others"));
        assert!(!fix(&names[..10]).contains("The others"));
    }

    #[test]
    fn a_person_hears_before_the_ranges_run_out() {
        assert!(room(FEW).ok);
        let few = room(FEW - 1);
        assert!(!few.ok && !few.can_fix && few.message.contains("49"), "{few:?}");
        assert!(few.fix.unwrap().contains("the bin"));
        assert!(room(0).message.contains("cannot start"));
    }
}
