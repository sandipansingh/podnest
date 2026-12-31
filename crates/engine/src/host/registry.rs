//! Where an image comes from, before Docker connects there.
//!
//! A person types the name of an image, and it may name any registry. Docker connects to it from
//! inside the server, past its firewall.

use std::net::IpAddr;

use podnest_core::{Error, Result};
use podnest_integrations::network::{Place, Reach, Unreachable, place};
use tokio::net::lookup_host;

/// Registries that many people use. Whoever publishes an image there cannot choose where Docker is
/// sent to sign in. The image itself can still name other addresses for its layers. Docker may ask
/// those, but it keeps nothing that does not match the image's own checksums.
const KNOWN: [&str; 12] = [
    "codeberg.org",
    "docker.elastic.co",
    "docker.gitea.com",
    "gcr.io",
    "ghcr.io",
    "lscr.io",
    "mcr.microsoft.com",
    "mirror.gcr.io",
    "public.ecr.aws",
    "quay.io",
    "registry.gitlab.com",
    "registry.k8s.io",
];

/// Who downloads an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Docker itself. It connects from the server, wherever the registry sends it.
    Docker,
    /// The builder, whose network reaches only the internet.
    Builder,
}

/// Refuses an image whose registry is on this server or, for other teams than the first, in a
/// private network.
///
/// Docker looks the name up again by itself, and follows where the registry sends it. So it only
/// downloads for the first team, from registries that are known or that no stranger can own.
pub async fn check(image: &str, reach: Reach) -> Result<Way> {
    let Some((host, port)) = registry_of(image) else {
        return Ok(known(reach));
    };
    let refuse = |why: &str| Err(Error::invalid("image", format!("The image \"{image}\" {why}")));
    let Ok(found) = lookup_host((host, port)).await else {
        return refuse("names a registry that does not exist. Check its name.");
    };
    // Docker may take any of them, so one that is not allowed is enough.
    let mut public = true;
    for address in found {
        public &= place(address.ip()) == Place::Public;
        match reach.check(address.ip()) {
            Ok(()) => {}
            Err(Unreachable::Refused(Place::Private)) => {
                return refuse(
                    "is in a private network. Only the team that owns this install can use images \
                     from there.",
                );
            }
            Err(_) => {
                return refuse(
                    "names a registry on this server itself. Podnest never downloads from there.",
                );
            }
        }
    }
    if !public {
        // The owner of a name can have it lead inside now, and elsewhere when Docker asks.
        return if is_local(host) {
            Ok(Way::Docker)
        } else {
            refuse(
                "is in a private network, but its registry has a name that somebody on the \
                 internet can own. Use the registry's IP address instead.",
            )
        };
    }
    let is_known = port == 443 && KNOWN.iter().any(|known| host.eq_ignore_ascii_case(known));
    Ok(if is_known { known(reach) } else { Way::Builder })
}

/// For registries that are known. Other teams get nothing from Docker's own network.
fn known(reach: Reach) -> Way {
    if reach.first_team { Way::Docker } else { Way::Builder }
}

/// Whether nobody on the internet decides where this leads: an address, or a name that exists only
/// in private networks.
fn is_local(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let ends = [".lan", ".local", ".internal", ".home.arpa"];
    host.parse::<IpAddr>().is_ok()
        || !host.contains('.')
        || ends.iter().any(|end| host.ends_with(end))
}

/// The error of a download, without the words of the other side.
pub fn without_answer(error: Error, image: &str) -> Error {
    match error {
        Error::Conflict { .. } => Error::conflict(format!(
            "The image {image} could not be downloaded. Check that its registry works and that \
             the image is public, or that its connection may read it."
        )),
        error => error,
    }
}

/// The host and port in an image's name, as Docker reads it. `None` for Docker Hub.
fn registry_of(image: &str) -> Option<(&str, u16)> {
    let (first, _) = image.split_once('/')?;
    let is_host = first.contains(['.', ':'])
        || first == "localhost"
        || first.chars().any(|c| c.is_ascii_uppercase());
    if !is_host || matches!(first, "docker.io" | "index.docker.io") {
        return None;
    }
    // An IPv6 address stands in brackets.
    let (host, port) = match first.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, port.parse().unwrap_or(443)),
        _ => (first, 443),
    };
    Some((host.trim_start_matches('[').trim_end_matches(']'), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_is_found_as_docker_does() {
        for hub in ["nginx", "nginx:1.27", "library/nginx", "docker.io/library/nginx", "a/b/c:1"] {
            assert_eq!(registry_of(hub), None, "{hub}");
        }
        for (image, registry) in [
            ("ghcr.io/a/b:1", ("ghcr.io", 443)),
            ("localhost/a", ("localhost", 443)),
            ("shop:5000/a@sha256:00", ("shop", 5000)),
            ("SHOP/a", ("SHOP", 443)),
            ("10.0.0.5:5000/a", ("10.0.0.5", 5000)),
            ("[::1]:5000/a", ("::1", 5000)),
            ("[fd00::1]/a", ("fd00::1", 443)),
        ] {
            assert_eq!(registry_of(image), Some(registry), "{image}");
        }
    }

    #[tokio::test]
    async fn only_the_first_team_downloads_from_the_private_network_and_nobody_from_here() {
        let said = async |image: &str, first_team| {
            let done = check(image, Reach::new(first_team)).await;
            done.map_err(|error| error.public_message()).err().unwrap_or_default()
        };
        for first_team in [true, false] {
            for image in ["169.254.169.254/a", "0.0.0.0:5000/a", "[::]/a", "[fe80::1]/a", "0:80/a"]
            {
                assert!(said(image, first_team).await.contains("this server itself"), "{image}");
            }
            for image in ["nginx:1.27", "1.1.1.1/a"] {
                assert_eq!(said(image, first_team).await, "");
            }
            assert!(said("registry.invalid/a", first_team).await.contains("does not exist"));
        }
        for image in ["10.0.0.5:5000/a", "192.168.1.1/a", "[fd12::1]/a"] {
            assert_eq!(said(image, true).await, "");
            assert!(said(image, false).await.contains("private network"), "{image}");
        }
    }

    #[tokio::test]
    async fn docker_goes_only_to_registries_that_send_it_nowhere_else() {
        let way = async |image: &str, first| check(image, Reach::new(first)).await.unwrap();
        for image in ["nginx", "docker.io/library/nginx"] {
            assert_eq!(way(image, true).await, Way::Docker, "{image}");
            assert_eq!(way(image, false).await, Way::Builder, "{image}");
        }
        assert_eq!(way("10.0.0.5:5000/a", true).await, Way::Docker);
        // Needs no name server.
        for image in ["1.1.1.1/a", "1.1.1.1:5000/a", "[2606:4700::1]/a"] {
            assert_eq!(way(image, true).await, Way::Builder, "{image}");
        }
    }

    #[test]
    fn a_name_that_a_stranger_can_own_never_leads_docker_inside() {
        for host in ["10.0.0.5", "fd00::1", "shop", "nas.lan", "NAS.Local", "a.internal."] {
            assert!(is_local(host), "{host}");
        }
        // Docker reads the last one as an address, but it is not written as one.
        for host in ["evil.example", "lan.evil.example", "evil-lan.example", "10.1"] {
            assert!(!is_local(host), "{host}");
        }
    }

    #[test]
    fn other_teams_do_not_see_what_the_other_side_said() {
        let told = without_answer(Error::conflict("could not: -ERR secret"), "a.example/b");
        assert!(!told.public_message().contains("secret"));
        assert!(told.public_message().contains("a.example/b"));
        let kept = without_answer(Error::invalid("image", "was not found"), "a.example/b");
        assert!(kept.public_message().contains("was not found"));
    }
}
