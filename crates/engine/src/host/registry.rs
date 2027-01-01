//! Where an image comes from, before Docker connects there.
//!
//! A person types the name of an image, and it may name any registry. Docker connects to it from
//! inside the server, past its firewall.

use std::{net::IpAddr, time::Duration};

use podnest_core::{Error, Result};
use podnest_integrations::network::{Place, Reach, Unreachable, place};
use tokio::{net::lookup_host, time::Instant};

use crate::servers::processor::chip;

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

/// A registry that sends very slowly must not block a server's deploys.
pub const LONGEST_DOWNLOAD: Duration = Duration::from_secs(30 * 60);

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

/// Whether the image exists, but not for the processor that was asked for. Docker and the builder say
/// "not found" in the same line.
pub fn is_for_others(reason: &str) -> bool {
    ["no matching manifest for", "no match for platform"].iter().any(|text| reason.contains(text))
}

/// The error for that. `platform` is the one of the server that runs the image.
pub fn for_others(image: &str, platform: Option<&str>) -> Error {
    let chip = platform.map(|platform| format!(", {}", chip(platform))).unwrap_or_default();
    Error::invalid(
        "image",
        format!(
            "The image \"{image}\" has no version for this server's processor{chip}. Choose another \
             version or image, or a server with another processor."
        ),
    )
}

/// The pauses before a registry that is only busy is asked again.
const PAUSES: [Duration; 3] =
    [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(6)];
/// A registry that names a longer time is not only busy.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// How long after the first refusal one that names no time is still asked. It can be a limit for
/// hours, and Docker itself already waits 10 seconds each time.
const PATIENCE: Duration = Duration::from_secs(10);

/// Counts how often one download was tried.
#[derive(Default)]
pub struct Tries {
    done: usize,
    refused_at: Option<Instant>,
}

impl Tries {
    /// After a download failed: waits and returns true if it is worth another try. `image` is
    /// `None` if the builder did not name it.
    pub async fn again(&mut self, image: Option<&str>, reason: &str) -> bool {
        let waited = self.refused_at.get_or_insert_with(Instant::now).elapsed();
        let Some(pause) = pause(self.done, waited, image, reason) else { return false };
        self.done += 1;
        tracing::info!("{} is busy, next try in {pause:?}", image.map_or("a registry", host_in));
        tokio::time::sleep(pause).await;
        true
    }
}

fn pause(done: usize, waited: Duration, image: Option<&str>, reason: &str) -> Option<Duration> {
    let usual = *PAUSES.get(done)?;
    if !is_limit(reason) {
        return None;
    }
    if let Some(named) = named_pause(reason) {
        return (named <= LONGEST_PAUSE).then_some(usual.max(named));
    }
    // Docker Hub counts hours and names no time. Others may pass its words on.
    let hub = image.is_none_or(|image| registry_of(image).is_none());
    (!hub && !reason.contains("pull rate limit") && waited < PATIENCE).then_some(usual)
}

/// The time in "retry-after: 797.354µs, allowed: 44000/minute", which is how GitHub says it. A
/// number alone is in seconds.
fn named_pause(reason: &str) -> Option<Duration> {
    let reason = reason.to_ascii_lowercase();
    let (_, rest) = reason.split_once("retry-after:")?;
    let mut rest = rest.trim_start().split([',', ' ', '\n', '"', ';']).next()?;
    if let Ok(seconds) = rest.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let mut all = 0.0;
    while !rest.is_empty() {
        let (number, unit) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit() && c != '.')?);
        let (unit, next) = unit
            .split_at(unit.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(unit.len()));
        let seconds = match unit {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        all += number.parse::<f64>().ok()? * seconds;
        rest = next;
    }
    Some(Duration::try_from_secs_f64(all).unwrap_or(Duration::MAX))
}

/// Whether a registry allows no more downloads, in what Docker or the builder says.
pub fn is_limit(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    // The builder repeats the whole command of a step that failed.
    !reason.contains("did not complete successfully")
        && ["toomanyrequests", "429 too many requests"].iter().any(|word| reason.contains(word))
}

/// The error for it. Every team may read it, because nothing in it comes from the registry.
pub fn limited(image: &str, has_login: bool) -> Error {
    let registry = title(image);
    let whose = if has_login { "with this account" } else { "from this server" };
    Error::invalid(
        "image",
        format!(
            "{registry} allows no more downloads {whose} for now, so the image {image} could not \
             be downloaded. Try again later."
        ),
    )
}

/// Adds what helps against that limit, where a person can choose a connection. `choose` says how.
pub fn advise(error: Error, image: &str, choose: &str) -> Error {
    if error.public_message() != limited(image, false).public_message() {
        return error;
    }
    let message = format!(
        "{} Or add a connection to {} with your own account under Settings, Connections, and \
         {choose}.",
        error.public_message(),
        host_in(image)
    );
    Error::invalid("image", message)
}

fn title(image: &str) -> String {
    match host_in(image) {
        "Docker Hub" => "Docker Hub".to_owned(),
        host => format!("The registry {host}"),
    }
}

/// As a person wrote it, with its port.
fn host_in(image: &str) -> &str {
    let host = image.split_once('/').map(|(host, _)| host);
    host.filter(|_| registry_of(image).is_some()).unwrap_or("Docker Hub")
}

/// The image that the builder asked a registry about when it failed.
pub fn image_in(error: &str) -> Option<&str> {
    let (_, rest) = error.split_once("source metadata for ")?;
    rest.split([' ', '\n']).next()?.strip_suffix(':').filter(|image| image.len() < 300)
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
    fn an_image_for_another_processor_is_known_by_the_words_about_it() {
        for reason in [
            "no matching manifest for linux/arm64/v8 in the manifest list entries",
            "no matching manifest for linux/arm64/v8 in the manifest list entries: no match for \
             platform in manifest: not found",
            "failed to resolve source metadata for docker.io/a/b:1: no match for platform in \
             manifest: not found",
        ] {
            assert!(is_for_others(reason), "{reason}");
        }
        assert!(!is_for_others("manifest for a/b:1 not found: manifest unknown"));
        let error = for_others("a/b:1", Some("linux/arm64")).public_message();
        assert!(error.contains("this server's processor, ARM (arm64). "), "{error}");
    }

    #[test]
    fn other_teams_do_not_see_what_the_other_side_said() {
        let told = without_answer(Error::conflict("could not: -ERR secret"), "a.example/b");
        assert!(!told.public_message().contains("secret"));
        assert!(told.public_message().contains("a.example/b"));
        let kept = without_answer(Error::invalid("image", "was not found"), "a.example/b");
        assert!(kept.public_message().contains("was not found"));
    }
    #[test]
    fn a_limit_is_known_by_the_words_of_the_programs() {
        for reason in [
            "toomanyrequests: You have reached your unauthenticated pull rate limit. \
             https://www.docker.com/increase-rate-limit",
            "unexpected status from HEAD request to https://registry-1.docker.io/v2/library/a/\
             manifests/1: 429 Too Many Requests",
            "error from registry: retry-after: 1ms, allowed: 44000/minute, toomanyrequests",
        ] {
            assert!(is_limit(reason), "{reason}");
        }
        for reason in [
            "unexpected status: 500 Internal Server Error",
            "sha256:429 was not found",
            "process \"/bin/sh -c echo 429 Too Many Requests\" did not complete successfully: \
             exit code: 1",
        ] {
            assert!(!is_limit(reason), "{reason}");
        }
    }

    #[test]
    fn only_a_short_limit_is_worth_another_try() {
        let pause = |done, image, reason: &str| pause(done, Duration::ZERO, image, reason);
        let seconds = |seconds| Some(Duration::from_secs(seconds));
        let ours = Some("ghcr.io/a/b:1");
        let busy = "error from registry: retry-after: 797.354µs, allowed: 44000/minute, \
                    toomanyrequests";
        for (tries, wait) in [(0, seconds(1)), (1, seconds(3)), (2, seconds(6)), (3, None)] {
            assert_eq!(pause(tries, ours, busy), wait);
            // The builder does not always name the image.
            assert_eq!(pause(tries, None, busy), wait);
        }
        for (named, wait) in [
            ("20", seconds(20)),
            ("20s", seconds(20)),
            ("0m7.5s", Some(Duration::from_millis(7500))),
            ("30", seconds(30)),
            ("31", None),
            ("1h2m", None),
            ("99999999999999999999999h", None),
        ] {
            let reason = format!("toomanyrequests: retry-after: {named}, allowed: 1/minute");
            assert_eq!(pause(0, ours, &reason), wait, "{named}");
        }
        let plain = "unexpected status from HEAD request: 429 Too Many Requests";
        assert_eq!(pause(0, ours, plain), seconds(1));
        assert_eq!(pause(0, ours, "toomanyrequests, retry-after: soon"), seconds(1));
        assert_eq!(super::pause(1, PATIENCE, ours, plain), None);
        assert_eq!(super::pause(1, PATIENCE, ours, busy), seconds(3));
        // Docker Hub's is for hours, and a person should know at once.
        for image in [Some("nginx:1"), Some("docker.io/library/nginx:1"), None] {
            assert_eq!(pause(0, image, plain), None, "{image:?}");
        }
        let hub = "toomanyrequests: You have reached your unauthenticated pull rate limit.";
        assert_eq!(pause(0, Some("mirror.example/nginx"), hub), None);
        assert_eq!(pause(0, ours, "manifest unknown"), None);
    }

    #[test]
    fn a_connection_is_advised_only_where_there_is_none() {
        let told = |error: Error| error.public_message();
        let without = told(advise(limited("nginx:1", false), "nginx:1", "choose it"));
        assert!(without.starts_with("Docker Hub allows no more downloads from this server"));
        assert!(without.contains("add a connection to Docker Hub"), "{without}");
        let with = told(advise(limited("ghcr.io/a/b", true), "ghcr.io/a/b", "choose it"));
        assert!(
            with.starts_with("The registry ghcr.io allows no more downloads with this account")
        );
        assert!(!with.contains("add a connection"), "{with}");
        assert_eq!(told(advise(Error::conflict("no"), "nginx:1", "choose it")), "no");
        // Every team may read it.
        assert_eq!(
            told(without_answer(limited("nginx:1", false), "nginx:1")),
            told(limited("nginx:1", false))
        );
    }

    #[test]
    fn a_base_image_is_found_in_what_the_builder_says() {
        for (error, image) in [
            (
                "failed to solve: node:22: failed to resolve source metadata for \
                 docker.io/library/node:22: failed to copy: 429 Too Many Requests",
                Some("docker.io/library/node:22"),
            ),
            (
                "failed to copy: https://production.cloudflare.docker.com/: 429 Too Many Requests",
                None,
            ),
        ] {
            assert_eq!(image_in(error), image);
        }
    }
}
