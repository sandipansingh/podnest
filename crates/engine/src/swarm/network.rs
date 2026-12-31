//! The two networks of a project on a Swarm.
//!
//! Docker's own way would lead every container out through `docker_gwbridge`, which the firewall of
//! Podnest does not cover: from there, a container reaches the private network of the servers, and
//! the address where a cloud hands out its keys. So the network between the servers has no way out
//! at all, and the way out is a second network with a bridge of its own on each server. The firewall
//! knows that bridge by its name.

use std::collections::HashMap;

use anyhow::anyhow;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{
        ConfigReference, Ipam, IpamConfig, NetworkCreateRequest, NetworkInspect,
    },
    query_parameters::InspectNetworkOptions,
};
use podnest_core::{Error, Result};

use super::plain_is_fine;
use crate::{deploy::SERVICE, host::labels, network::network_name};

const BRIDGE_NAME: &str = "com.docker.network.bridge.name";
/// Without it, whoever reaches a server's port 4789 could put packets into the network.
const ENCRYPTED: &str = "encrypted";
/// Next to the 10.211.0.0/16 of environments, so that the two never meet.
const FIRST: [u8; 2] = [10, 210];

/// The label of the servers that are ready for a project.
pub(super) fn node_label(service_id: &str) -> String {
    format!("podnest.{service_id}")
}

/// Between the servers. Caddy finds a service as `<service>.<network>`, as in an environment.
pub(super) fn between(service_id: &str) -> String {
    network_name(service_id)
}

/// The way out on each server.
pub(super) fn out(service_id: &str) -> String {
    format!("{}-out", network_name(service_id))
}

/// What `out` is made from on one server.
fn bridge(service_id: &str) -> String {
    format!("{}-bridge", network_name(service_id))
}

/// The address range and the name of the bridge. `podnest-x` means that the firewall lets it reach
/// the internet and nothing else. A project on a Swarm never gets more, whatever its team is.
fn range(number: u32) -> Result<(String, String)> {
    let [a, b] = FIRST;
    let from = u16::try_from(number)
        .ok()
        .and_then(|number| number.checked_mul(64))
        .ok_or_else(|| anyhow!("the range {number} does not exist"))?;
    let [c, d] = from.to_be_bytes();
    Ok((format!("{a}.{b}.{c}.{d}/26"), format!("podnest-xs{number}")))
}

fn all_labels(service_id: &str, environment_id: &str) -> HashMap<String, String> {
    let mut all = labels(environment_id);
    all.insert(SERVICE.to_owned(), service_id.to_owned());
    all
}

/// On every server, before a container of the project can come to it.
pub(super) async fn ensure_bridge(
    docker: &Docker,
    service_id: &str,
    environment_id: &str,
    number: u32,
) -> Result<()> {
    let (subnet, bridge_name) = range(number)?;
    let ipam = IpamConfig { subnet: Some(subnet), ..Default::default() };
    let request = NetworkCreateRequest {
        name: bridge(service_id),
        config_only: Some(true),
        ipam: Some(Ipam { config: Some(vec![ipam]), ..Default::default() }),
        // The firewall has rules for IPv4 only.
        enable_ipv6: Some(false),
        options: Some(HashMap::from([(BRIDGE_NAME.to_owned(), bridge_name)])),
        labels: Some(all_labels(service_id, environment_id)),
        ..Default::default()
    };
    ensure(docker, request).await
}

/// Once for the whole Swarm.
pub(super) async fn ensure_shared(
    manager: &Docker,
    service_id: &str,
    environment_id: &str,
) -> Result<()> {
    let options = (!plain_is_fine()).then(|| HashMap::from([(ENCRYPTED.into(), String::new())]));
    ensure(
        manager,
        NetworkCreateRequest {
            name: between(service_id),
            driver: Some("overlay".into()),
            scope: Some("swarm".into()),
            internal: Some(true),
            // For Caddy.
            attachable: Some(true),
            options,
            labels: Some(all_labels(service_id, environment_id)),
            ..Default::default()
        },
    )
    .await?;
    ensure(
        manager,
        NetworkCreateRequest {
            name: out(service_id),
            driver: Some("bridge".into()),
            scope: Some("swarm".into()),
            // Docker allows no labels or options beside it.
            config_from: Some(ConfigReference { network: Some(bridge(service_id)) }),
            ..Default::default()
        },
    )
    .await
}

async fn ensure(docker: &Docker, request: NetworkCreateRequest) -> Result<()> {
    for _ in 0..2 {
        match docker.inspect_network(&request.name, None::<InspectNetworkOptions>).await {
            Ok(found) => return is_same(&found, &request),
            Err(error) if status(&error) == Some(404) => {}
            Err(error) => return Err(explain(error)),
        }
        match docker.create_network(request.clone()).await {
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
    let subnet = |ipam: &Option<Ipam>| {
        let first = ipam.as_ref().and_then(|ipam| ipam.config.as_ref()?.first().cloned());
        first.and_then(|range| range.subnet)
    };
    let from = |from: &Option<ConfigReference>| {
        from.as_ref().and_then(|from| from.network.clone()).filter(|name| !name.is_empty())
    };
    // Made from another one, it shows the labels, options and range of that one or nothing.
    let of_its_own = wanted.config_from.is_none();
    let fine = (!of_its_own
        || of(&found.labels, SERVICE) == of(&wanted.labels, SERVICE)
            && of(&found.options, BRIDGE_NAME) == of(&wanted.options, BRIDGE_NAME))
        && (wanted.scope.is_none() || found.scope == wanted.scope)
        && (wanted.driver.is_none() || found.driver == wanted.driver)
        && of(&found.options, ENCRYPTED).is_some() == of(&wanted.options, ENCRYPTED).is_some()
        && found.internal.unwrap_or(false) == wanted.internal.unwrap_or(false)
        && found.config_only.unwrap_or(false) == wanted.config_only.unwrap_or(false)
        && from(&found.config_from) == from(&wanted.config_from)
        // Docker does not show the range of a network that others are made from. Its bridge has the
        // number of the range in its name.
        && (subnet(&found.ipam).is_none_or(|range| Some(range) == subnet(&wanted.ipam))
            || wanted.ipam.is_none());
    if fine {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "The network {} already exists on the Docker Swarm with other settings. Remove it, then \
         deploy again.",
        wanted.name
    )))
}

/// Whether nothing of the project's networks is left. Docker needs a moment after the last container.
pub(super) async fn remove(docker: &Docker, service_id: &str) -> Result<bool> {
    let mut gone = true;
    for name in [between(service_id), out(service_id), bridge(service_id)] {
        match docker.remove_network(&name).await {
            Ok(()) => {}
            Err(error) if status(&error) == Some(404) => {}
            Err(error) => {
                tracing::debug!("the network {name} stays for now: {error}");
                gone = false;
            }
        }
    }
    Ok(gone)
}

pub(super) fn status(error: &DockerError) -> Option<u16> {
    match error {
        DockerError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

pub(super) fn explain(error: DockerError) -> Error {
    match error {
        DockerError::DockerResponseServerError { status_code: 400 | 403 | 409 | 503, message } => {
            Error::conflict(format!("Docker Swarm refused it: {}", message.trim()))
        }
        error => Error::Internal(anyhow!(error).context("Docker Swarm")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The firewall goes by the start of the name, and Linux allows 15 characters.
    #[test]
    fn the_firewall_covers_the_way_out() {
        for (number, subnet, bridge) in [
            (0, "10.210.0.0/26", "podnest-xs0"),
            (5, "10.210.1.64/26", "podnest-xs5"),
            (1023, "10.210.255.192/26", "podnest-xs1023"),
        ] {
            assert_eq!(range(number).unwrap(), (subnet.to_owned(), bridge.to_owned()));
            assert!(bridge.len() <= 15);
        }
        assert!(range(1024).is_err());
        let firewall = include_str!("../../../../install/server/podnest-firewall");
        assert!(firewall.contains(r#"bridges() { echo "podnest-+""#));
    }

    #[test]
    fn a_network_that_is_not_safe_is_refused() {
        let labels = Some(HashMap::from([(SERVICE.to_owned(), "svc_1".to_owned())]));
        let options = Some(HashMap::from([(ENCRYPTED.to_owned(), String::new())]));
        let wanted = NetworkCreateRequest {
            name: "podnest-svc_1".into(),
            internal: Some(true),
            options: options.clone(),
            labels: labels.clone(),
            ..Default::default()
        };
        let same = NetworkInspect { internal: Some(true), options, labels, ..Default::default() };
        is_same(&same, &wanted).unwrap();
        for wrong in [
            NetworkInspect { internal: Some(false), ..same.clone() },
            NetworkInspect { options: None, ..same.clone() },
            NetworkInspect { labels: None, ..same.clone() },
        ] {
            assert_eq!(is_same(&wrong, &wanted).unwrap_err().code(), "conflict");
        }

        // What Docker 29 shows of a bridge that it has made just as wanted.
        let bridge = |name: &str| Some(HashMap::from([(BRIDGE_NAME.to_owned(), name.to_owned())]));
        let ipam = IpamConfig { subnet: Some("10.210.0.0/26".into()), ..Default::default() };
        let wanted = NetworkCreateRequest {
            config_only: Some(true),
            ipam: Some(Ipam { config: Some(vec![ipam]), ..Default::default() }),
            options: bridge("podnest-xs0"),
            ..Default::default()
        };
        let same = NetworkInspect {
            config_only: Some(true),
            ipam: Some(Ipam::default()),
            options: bridge("podnest-xs0"),
            ..Default::default()
        };
        is_same(&same, &wanted).unwrap();
        for wrong in [
            NetworkInspect { options: bridge("podnest-xs1"), ..same.clone() },
            NetworkInspect { options: None, ..same.clone() },
            NetworkInspect { config_only: None, ..same.clone() },
        ] {
            assert_eq!(is_same(&wrong, &wanted).unwrap_err().code(), "conflict");
        }

        // The way out must be made from the bridge that the firewall knows.
        let from = |name: &str| Some(ConfigReference { network: Some(name.into()) });
        let wanted = NetworkCreateRequest {
            driver: Some("bridge".into()),
            scope: Some("swarm".into()),
            config_from: from("podnest-svc_1-bridge"),
            ..Default::default()
        };
        let same = NetworkInspect {
            driver: Some("bridge".into()),
            scope: Some("swarm".into()),
            config_from: from("podnest-svc_1-bridge"),
            ..Default::default()
        };
        is_same(&same, &wanted).unwrap();
        for wrong in [
            NetworkInspect { config_from: from("other"), ..same.clone() },
            NetworkInspect { config_from: None, ..same.clone() },
            NetworkInspect { scope: Some("local".into()), ..same.clone() },
        ] {
            assert_eq!(is_same(&wrong, &wanted).unwrap_err().code(), "conflict");
        }
    }
}
