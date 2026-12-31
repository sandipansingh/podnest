//! The networks between Caddy and the apps. Somebody may have removed one by hand.
//!
//! Repair starts what is missing or stopped, but an app that runs without its network looks fine
//! to it.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Context;
use bollard::{
    Docker,
    models::{EndpointSettings, NetworkConnectRequest},
    query_parameters::ListContainersOptionsBuilder,
};
use podnest_actions::LOCAL_SERVER;
use podnest_core::{OrInternal, Result};

use super::{Finding, bad, good, inspect};
use crate::{
    Engine,
    deploy::DEPLOY,
    network::{self, network_name},
    sites::live,
};

const NAME: &str = "networks";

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
    let (host, caddy) = (engine.host(LOCAL_SERVER)?, engine.caddy(LOCAL_SERVER)?);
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
        docker
            .connect_network(&network, request)
            .await
            .with_context(|| format!("connecting {} to {network}", app.deploy))
            .internal()?;
    }
    Ok(())
}

async fn find(engine: &Engine, docker: &Docker) -> Result<Broken> {
    let live = live(engine, LOCAL_SERVER).await?;
    let mut broken = Broken::default();
    let container = engine.caddy(LOCAL_SERVER)?.container().to_owned();
    // Without Caddy, there is another finding.
    if let Some(caddy) = inspect(docker, &container).await? {
        let networks = caddy.network_settings.and_then(|settings| settings.networks);
        let networks = networks.unwrap_or_default();
        let missing = |id: &&String| !networks.contains_key(&network_name(id));
        broken.caddy =
            live.iter().map(|(s, _)| &s.environment_id).filter(missing).cloned().collect();
    }

    // Only those that run.
    let of_apps = HashMap::from([("label", vec![DEPLOY])]);
    let options = ListContainersOptionsBuilder::default().filters(&of_apps).build();
    let running: HashMap<String, HashSet<String>> = docker
        .list_containers(Some(options))
        .await
        .internal()?
        .into_iter()
        .filter_map(|container| {
            let name = container.names?.first()?.trim_start_matches('/').to_owned();
            let networks = container.network_settings.and_then(|settings| settings.networks);
            Some((name, networks.unwrap_or_default().into_keys().collect()))
        })
        .collect();
    broken.apps = live
        .into_iter()
        .filter(|(service, deploy)| {
            let networks = running.get(&deploy.id);
            networks.is_some_and(|all| !all.contains(&network_name(&service.environment_id)))
        })
        .map(|(service, deploy)| App {
            deploy: deploy.id,
            slug: service.slug,
            environment: service.environment_id,
        })
        .collect();
    Ok(broken)
}
