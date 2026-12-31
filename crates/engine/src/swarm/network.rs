//! The network of a project on a Swarm, between the servers.
//!
//! Its containers go out through `docker_gwbridge`, the bridge that Docker has on each server for
//! all of a Swarm. By itself Docker lets them reach the private network of the servers, and the
//! address where a cloud hands out its keys. So Podnest's firewall covers that bridge on every server
//! before a container can come to it (`firewall.rs`).
//!
//! A bridge for each project would need no change for other stacks, but Docker cannot start a
//! container on such a network any more after a server has crashed ("network ... exists", tried with
//! Docker 29.10, https://github.com/moby/moby/issues/37087).

use std::collections::HashMap;

use anyhow::anyhow;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{NetworkCreateRequest, NetworkInspect},
    query_parameters::InspectNetworkOptions,
};
use podnest_core::{Error, Result};

use super::plain_is_fine;
use crate::{deploy::SERVICE, host::labels, network::network_name};

/// Without it, whoever reaches a server's port 4789 could put packets into the network.
const ENCRYPTED: &str = "encrypted";
const WAY_OUT: &str = "docker_gwbridge";
/// Whether containers on one bridge reach each other. All projects share this one.
pub(super) const WAY_OUT_IS_WRONG: &str = "its network docker_gwbridge has other settings than \
    Docker gives it, so projects could reach each other";
const TALK: &str = "com.docker.network.bridge.enable_icc";
const BRIDGE_NAME: &str = "com.docker.network.bridge.name";

/// The label of the servers that are ready for a project.
pub(super) fn node_label(service_id: &str) -> String {
    format!("podnest.{service_id}")
}

/// Caddy finds a service as `<service>.<network>`, as in an environment.
pub(super) fn between(service_id: &str) -> String {
    network_name(service_id)
}

/// Whether projects are kept apart on the bridge they share. Docker makes it so, but a person can
/// make it themselves with other settings. An error only says that Docker did not answer.
pub(super) async fn check_way_out(docker: &Docker) -> Result<bool> {
    let found = docker.inspect_network(WAY_OUT, None::<InspectNetworkOptions>).await;
    let found = found.map_err(explain)?;
    Ok(is_apart(&found))
}

fn is_apart(found: &NetworkInspect) -> bool {
    let option = |name: &str| found.options.as_ref()?.get(name).map(String::as_str);
    option(TALK) == Some("false")
        && option(BRIDGE_NAME) == Some(WAY_OUT)
        // The firewall gives nothing a way out over IPv6, but there is no need to try.
        && found.driver.as_deref() == Some("bridge")
}

/// Once for the whole Swarm.
pub(super) async fn ensure(manager: &Docker, service_id: &str, environment_id: &str) -> Result<()> {
    let mut labels = labels(environment_id);
    labels.insert(SERVICE.to_owned(), service_id.to_owned());
    let request = NetworkCreateRequest {
        name: between(service_id),
        driver: Some("overlay".into()),
        scope: Some("swarm".into()),
        // For Caddy.
        attachable: Some(true),
        options: (!plain_is_fine()).then(|| HashMap::from([(ENCRYPTED.into(), String::new())])),
        labels: Some(labels),
        ..Default::default()
    };
    for _ in 0..2 {
        match manager.inspect_network(&request.name, None::<InspectNetworkOptions>).await {
            Ok(found) => return is_same(&found, &request),
            Err(error) if status(&error) == Some(404) => {}
            Err(error) => return Err(explain(error)),
        }
        match manager.create_network(request.clone()).await {
            Ok(_) => return Ok(()),
            // Somebody else made it in between.
            Err(error) if status(&error) == Some(409) => {}
            Err(error) => return Err(explain(error)),
        }
    }
    Err(anyhow!("the network {} is there and is not", request.name).into())
}

/// A network with this name that is not safe must never be used.
fn is_same(found: &NetworkInspect, wanted: &NetworkCreateRequest) -> Result<()> {
    let of = |all: &Option<HashMap<String, String>>, name: &str| {
        all.as_ref().and_then(|all| all.get(name)).cloned()
    };
    let fine = of(&found.labels, SERVICE) == of(&wanted.labels, SERVICE)
        && of(&found.options, ENCRYPTED).is_some() == of(&wanted.options, ENCRYPTED).is_some()
        && found.scope == wanted.scope
        && found.driver == wanted.driver;
    if fine {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "The network {} already exists on the Docker Swarm with other settings. Remove it, then \
         deploy again.",
        wanted.name
    )))
}

/// Whether the network is gone. Docker needs a moment after the last container.
pub(super) async fn remove(docker: &Docker, service_id: &str) -> Result<bool> {
    let name = between(service_id);
    match docker.remove_network(&name).await {
        Ok(()) => Ok(true),
        Err(error) if status(&error) == Some(404) => Ok(true),
        Err(error) => {
            tracing::debug!("the network {name} stays for now: {error}");
            Ok(false)
        }
    }
}

pub(super) fn status(error: &DockerError) -> Option<u16> {
    match error {
        DockerError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

/// In words for a person, when most managers are lost.
pub(super) const NO_MAJORITY: &str = "The Docker Swarm has lost too many of its managers, so \
    nothing can be changed. What runs keeps running. Bring the managers back first.";

const CUT_OFF: &str = "A server of the Docker Swarm has just stopped answering. What runs keeps \
    running. Try again in a minute.";

pub(super) fn explain(error: DockerError) -> Error {
    match error {
        // It takes a moment until the last manager knows, and until then it gives other errors.
        DockerError::DockerResponseServerError { status_code: 500 | 503, message }
            if [
                "does not have a leader",
                "lost leader status",
                "deadline exceeded",
                "too few managers",
            ]
            .iter()
            .any(|text| message.contains(text)) =>
        {
            Error::conflict(NO_MAJORITY)
        }
        // Its connection to the others, or ours to it, has just broken.
        DockerError::DockerResponseServerError { ref message, .. }
            if ["code = Unavailable", "code = Canceled"]
                .iter()
                .any(|text| message.contains(text)) =>
        {
            tracing::warn!("a Docker Swarm is cut off: {error}");
            Error::conflict(CUT_OFF)
        }
        DockerError::HyperLegacyError { .. }
        | DockerError::HyperResponseError { .. }
        | DockerError::IOError { .. }
        | DockerError::RequestTimeoutError => {
            tracing::warn!("a server of a Docker Swarm does not answer: {error}");
            Error::conflict(CUT_OFF)
        }
        DockerError::DockerResponseServerError { status_code: 400 | 403 | 409 | 503, message } => {
            Error::conflict(format!("Docker Swarm refused it: {}", message.trim()))
        }
        error => Error::Internal(anyhow!(error).context("Docker Swarm")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_few_managers_are_said_in_words() {
        let error = |message: &str| DockerError::DockerResponseServerError {
            status_code: 500,
            message: message.into(),
        };
        let lost = "rpc error: code = Unknown desc = The swarm does not have a leader.";
        assert!(explain(error(lost)).public_message().contains("too many of its managers"));
        let late = "rpc error: code = DeadlineExceeded desc = context deadline exceeded";
        assert!(explain(error(late)).public_message().contains("too many of its managers"));
        let first = "rpc error: code = Unknown desc = raft: failed to process the request: node lost \
                     leader status";
        assert!(explain(error(first)).public_message().contains("too many of its managers"));
        // A manager has just gone, and Docker does not know yet what that means.
        for broken in ["Unavailable desc = connection error", "Canceled desc = grpc: closing"] {
            let broken = error(&format!("rpc error: code = {broken}"));
            assert!(explain(broken).public_message().contains("Try again"));
        }
        let cut = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        assert!(explain(DockerError::IOError { err: cut }).public_message().contains("Try again"));
        assert_eq!(explain(error("something else")).code(), "internal");
    }

    #[test]
    fn a_network_that_is_not_safe_is_refused() {
        let labels = Some(HashMap::from([(SERVICE.to_owned(), "svc_1".to_owned())]));
        let options = Some(HashMap::from([(ENCRYPTED.to_owned(), String::new())]));
        let (scope, driver) = (Some("swarm".to_owned()), Some("overlay".to_owned()));
        let wanted = NetworkCreateRequest {
            name: "podnest-svc_1".into(),
            options: options.clone(),
            labels: labels.clone(),
            scope: scope.clone(),
            driver: driver.clone(),
            ..Default::default()
        };
        let same = NetworkInspect { options, labels, scope, driver, ..Default::default() };
        is_same(&same, &wanted).unwrap();
        for wrong in [
            NetworkInspect { options: None, ..same.clone() },
            NetworkInspect { labels: None, ..same.clone() },
            NetworkInspect { scope: Some("local".into()), ..same.clone() },
            NetworkInspect { driver: Some("bridge".into()), ..same.clone() },
        ] {
            assert_eq!(is_same(&wrong, &wanted).unwrap_err().code(), "conflict");
        }
    }

    #[test]
    fn projects_must_be_apart_on_the_shared_bridge() {
        let bridge = |options: &[(&str, &str)]| NetworkInspect {
            driver: Some("bridge".into()),
            options: Some(options.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()),
            ..Default::default()
        };
        assert!(is_apart(&bridge(&[(TALK, "false"), (BRIDGE_NAME, WAY_OUT)])));
        assert!(!is_apart(&bridge(&[(TALK, "true"), (BRIDGE_NAME, WAY_OUT)])));
        assert!(!is_apart(&bridge(&[(BRIDGE_NAME, WAY_OUT)])));
        // The firewall goes by the name.
        assert!(!is_apart(&bridge(&[(TALK, "false"), (BRIDGE_NAME, "other")])));
        assert!(!is_apart(&bridge(&[(TALK, "false")])));
        let firewall = include_str!("../../../../install/server/podnest-firewall");
        assert!(firewall.contains(&format!("gwbridge={WAY_OUT}\n")));
    }
}
