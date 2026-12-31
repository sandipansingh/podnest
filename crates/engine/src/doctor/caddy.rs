//! Caddy, which every visitor goes through.

use std::{path::Path, time::Duration};

use anyhow::anyhow;
use bollard::Docker;
use http_body_util::{BodyExt, Empty};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_actions::LOCAL_SERVER;
use podnest_core::{Error, Result};
use serde_json::Value;
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

use super::{Finding, bad, good, inspect};
use crate::{Engine, sites};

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
    let state = found.state.unwrap_or_default();
    if state.restarting == Some(true) {
        let message = "Caddy crashes again and again.";
        let by_hand = format!("On the server, see \"docker logs {container}\".");
        return Ok(bad(NAME, message, &by_hand, false));
    }
    if state.running != Some(true) {
        let message = "Caddy is stopped, so nobody can open a site.";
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
    let container = engine.caddy(LOCAL_SERVER).await?.container().to_owned();
    let gone = || Error::conflict(format!("Caddy's container is gone. {REMAKE}"));
    let state = inspect(docker, &container).await?.ok_or_else(gone)?.state.unwrap_or_default();
    if state.running != Some(true) {
        docker
            .start_container(&container, None)
            .await
            .map_err(|error| Error::conflict(why(&error.to_string())))?;
    }
    for _ in 0..TRIES {
        if settings(&engine.config.caddy_socket).await.is_ok() {
            return engine.apply_routes(LOCAL_SERVER).await;
        }
        sleep(Duration::from_millis(500)).await;
    }
    // The check afterwards says what is wrong.
    Ok(())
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
            address.rsplit_once(':')?.1.parse::<u16>().ok()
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
        ] {
            assert!(why(error).contains("uses port 443."), "{}", why(error));
        }
        assert_eq!(why("no such file"), "Caddy could not start: no such file");
    }
}
