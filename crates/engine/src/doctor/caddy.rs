//! Caddy, which every visitor goes through.

use std::{path::Path, time::Duration};

use anyhow::anyhow;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{
        ContainerInspectResponse, ContainerUpdateBody, NetworkDisconnectRequest, RestartPolicy,
        RestartPolicyNameEnum,
    },
    query_parameters::InspectNetworkOptions,
};
use http_body_util::{BodyExt, Empty};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_actions::LOCAL_SERVER;
use podnest_core::{Error, OrInternal, Result};
use serde_json::Value;
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

use super::{Finding, bad, good, inspect};
use crate::{Engine, network::network_name, routes::Caddy, sites};

const NAME: &str = "caddy";
const REMAKE: &str = "On the server, run \"docker compose --project-directory /opt/podnest up -d \
                      caddy\". Certificates and addresses are kept.";
const ANSWER: Duration = Duration::from_secs(10);
/// How long Caddy may take to start, in half seconds.
const TRIES: usize = 60;

pub async fn look(engine: &Engine, docker: &Docker) -> Result<Finding> {
    let container = engine.caddy(LOCAL_SERVER).await?.container().to_owned();
    let restart = format!("On the server, run \"docker restart {container}\".");
    let Some(found) = inspect(docker, &container).await? else {
        let message = "Caddy's container is gone, so nobody can open a site.";
        return Ok(bad(NAME, message, REMAKE, false));
    };
    let on_purpose = !comes_back(&found);
    let state = found.state.unwrap_or_default();
    if state.restarting == Some(true) {
        let message = "Caddy crashes again and again.";
        let by_hand = format!("On the server, see \"docker logs {container}\".");
        return Ok(bad(NAME, message, &by_hand, false));
    }
    if state.running != Some(true) {
        let message = if on_purpose {
            "Caddy was stopped on purpose, so nobody can open a site."
        } else {
            "Caddy is stopped, so nobody can open a site."
        };
        return Ok(bad(
            NAME,
            message,
            &format!("On the server, run \"docker start {container}\"."),
            true,
        ));
    }
    let settings = match settings(&engine.config.caddy_socket).await {
        Ok(settings) => settings,
        Err(error) => {
            tracing::warn!("Caddy does not answer: {error:#}");
            return Ok(bad(NAME, "Caddy runs, but does not answer Podnest.", &restart, false));
        }
    };
    let servers = settings["apps"]["http"]["servers"].as_object();
    let empty = servers.is_none_or(|servers| servers.is_empty());
    if empty && !sites::of(engine, LOCAL_SERVER).await?.is_empty() {
        let message = "Caddy does not know any address, so nobody can open a site.";
        return Ok(bad(NAME, message, &restart, true));
    }
    Ok(good(NAME, "Caddy runs and knows all addresses."))
}

pub async fn fix(engine: &Engine, docker: &Docker) -> Result<()> {
    let caddy = engine.caddy(LOCAL_SERVER).await?;
    let found = inspect(docker, caddy.container()).await?.ok_or_else(gone)?;
    if !comes_back(&found) {
        // A person wants it back, so it also has to come back after a restart of the server.
        let name = Some(RestartPolicyNameEnum::UNLESS_STOPPED);
        let restart_policy = Some(RestartPolicy { name, maximum_retry_count: None });
        let change = ContainerUpdateBody { restart_policy, ..Default::default() };
        docker.update_container(caddy.container(), change).await.internal()?;
    }
    if start(&caddy).await? {
        engine.apply_routes(LOCAL_SERVER).await?;
    }
    // The check afterwards says what is wrong.
    Ok(())
}

fn gone() -> Error {
    Error::conflict(format!("Caddy's container is gone. {REMAKE}"))
}

/// Whether Docker starts it again after a crash or a restart of the server. A person who wants it
/// to stay stopped takes this rule away, and Podnest respects that too.
pub(crate) fn comes_back(caddy: &ContainerInspectResponse) -> bool {
    let policy = caddy.host_config.as_ref().and_then(|config| config.restart_policy.as_ref());
    !matches!(
        policy.and_then(|policy| policy.name),
        None | Some(RestartPolicyNameEnum::NO | RestartPolicyNameEnum::EMPTY)
    )
}

/// Starts the Caddy of any server if it is stopped. Returns whether it answers. The error is for
/// people.
pub(crate) async fn start(caddy: &Caddy) -> Result<bool> {
    let (docker, container) = (caddy.docker()?, caddy.container());
    let found = inspect(&docker, container).await?.ok_or_else(gone)?;
    if found.state.as_ref().and_then(|state| state.running) != Some(true) {
        let mut started = docker.start_container(container, None).await;
        if started.as_ref().is_err_and(|error| lost_network(&error.to_string()))
            && leave_lost_networks(&docker, container, &found).await?
        {
            started = docker.start_container(container, None).await;
        }
        started.map_err(|error| Error::conflict(why(&error.to_string())))?;
    }
    for _ in 0..TRIES {
        if caddy.open_requests(&[]).await.is_ok() {
            return Ok(true);
        }
        sleep(Duration::from_millis(500)).await;
    }
    Ok(false)
}

fn lost_network(error: &str) -> bool {
    error.contains("network") && error.contains("not found")
}

/// One network that somebody removed while Caddy was stopped would keep all sites down. So Caddy
/// leaves those of environments, and joins them again when they are back. Returns whether there
/// was one.
async fn leave_lost_networks(
    docker: &Docker,
    container: &str,
    found: &ContainerInspectResponse,
) -> Result<bool> {
    let networks = found.network_settings.as_ref().and_then(|all| all.networks.as_ref());
    let ours = network_name("env_");
    let mut left = false;
    for network in networks.into_iter().flat_map(|all| all.keys()) {
        if !network.starts_with(&ours) {
            continue;
        }
        let there = docker.inspect_network(network, None::<InspectNetworkOptions>).await;
        if !matches!(there, Err(DockerError::DockerResponseServerError { status_code: 404, .. })) {
            continue;
        }
        let request =
            NetworkDisconnectRequest { container: container.to_owned(), force: Some(true) };
        docker.disconnect_network(network, request).await.internal()?;
        left = true;
    }
    Ok(left)
}

/// What Caddy does now.
async fn settings(socket: &Path) -> anyhow::Result<Value> {
    let ask = async {
        let stream = UnixStream::connect(socket).await?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection);
        let request =
            Request::get("/config/").header("Host", "localhost").body(Empty::<Bytes>::new())?;
        let answer = sender.send_request(request).await?;
        if answer.status() != StatusCode::OK {
            return Err(anyhow!("it answers {}", answer.status()));
        }
        Ok(serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?)
    };
    timeout(ANSWER, ask).await?
}

/// Most often another program took port 80 or 443, and the person must know which port.
fn why(error: &str) -> String {
    let taken = ["already allocated", "already in use"].iter().any(|text| error.contains(text));
    let port = error
        .split_whitespace()
        .filter_map(|word| {
            let address = word.trim_end_matches(':');
            let address = address.trim_end_matches("/tcp").trim_end_matches("/udp");
            // Some versions of Docker write the container's own address and port behind it.
            let (_, first) = address.split_once("]:").or_else(|| address.split_once(':'))?;
            let first = first.split(':').next()?.parse::<u16>().ok();
            first.or_else(|| address.rsplit_once(':')?.1.parse().ok())
        })
        .next_back();
    match port {
        Some(port) if taken => format!(
            "Another program on the server uses port {port}. Stop that program, then try again."
        ),
        _ => format!("Caddy could not start: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_port_is_named() {
        for error in [
            "Docker responded with status code 500: driver failed programming external \
             connectivity on endpoint podnest-caddy (97462fb4): Bind for 0.0.0.0:443 failed: port \
             is already allocated",
            "failed to bind host port 0.0.0.0:443/tcp: address already in use",
            "failed to bind host port for 0.0.0.0:443:172.18.0.2:443/tcp: address already in use",
            "listen tcp4 0.0.0.0:443: bind: address already in use",
            "failed to bind host port for 0.0.0.0:443:172.18.0.2:8443/tcp: address already in use",
            "failed to bind host port for [::]:443:[fd00::3]:8443/tcp: address already in use",
            "Bind for :::443 failed: port is already allocated",
            "Bind for [::]:443 failed: port is already allocated",
        ] {
            assert!(why(error).contains("uses port 443."), "{}", why(error));
        }
        assert_eq!(why("no such file"), "Caddy could not start: no such file");
    }
}
