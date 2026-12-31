//! Finds out whether a build failed because it tried to reach a private network.
//!
//! The firewall on the server drops such a connection, so the program in the build only says that
//! nobody answered. People would look for the mistake in the wrong place.

use std::{net::IpAddr, time::Duration};

use podnest_integrations::network::{Place, place};
use tokio::net::lookup_host;

const LONGEST_LOOKUP: Duration = Duration::from_secs(3);
const MOST_LOOKUPS: usize = 5;

/// How programs say that they got no connection, in small letters.
const NO_CONNECTION: [&str; 12] = [
    "timed out",
    "timeout",
    "etimedout",
    "refused",
    "unreachable",
    "ehostunreach",
    "enetunreach",
    "no route to host",
    "could not connect",
    "couldn't connect",
    "failed to connect",
    "failed to establish a new connection",
];

/// The first private address, or name of one, in the lines that speak of a failed connection.
///
/// Some programs, such as busybox's `wget`, do not say where they wanted to go. Then `error` is
/// searched, because BuildKit repeats the failed command there.
pub async fn unreachable(lines: &[String], error: &str) -> Option<String> {
    let no_connection = |line: &&str| {
        let line = line.to_lowercase();
        NO_CONNECTION.iter().any(|words| line.contains(words))
    };
    let failed: Vec<&str> = lines.iter().map(String::as_str).filter(no_connection).collect();
    let (mut addresses, mut names) = hosts(&failed);
    if addresses.is_empty() && names.is_empty() && (!failed.is_empty() || no_connection(&error)) {
        (addresses, names) = hosts(&[error]);
    }
    let is_private = |ip: IpAddr| !ip.is_loopback() && place(ip) != Place::Public;
    if let Some(found) = addresses.iter().find(|ip| ip.parse().is_ok_and(is_private)) {
        return Some((*found).to_owned());
    }
    let look = async {
        // The last ones are most likely the reason.
        for name in names.iter().rev().take(MOST_LOOKUPS) {
            if let Ok(mut found) = lookup_host((*name, 0)).await
                && found.any(|address| is_private(address.ip()))
            {
                return Some((*name).to_owned());
            }
        }
        None
    };
    tokio::time::timeout(LONGEST_LOOKUP, look).await.ok().flatten()
}

/// The addresses and the names in these lines.
fn hosts<'a>(lines: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut addresses, mut names) = (vec![], vec![]);
    for line in lines {
        for word in line.split(|c: char| c.is_whitespace() || "\"'`(),;<>=".contains(c)) {
            match host(word) {
                Some(host) if host.parse::<IpAddr>().is_ok() => addresses.push(host),
                Some(host) if word.contains("://") && !names.contains(&host) => names.push(host),
                _ => {}
            }
        }
    }
    (addresses, names)
}

/// The host in `10.0.0.5:4873`, `[fd00::1]:80` or `http://name:4873/path`.
fn host(word: &str) -> Option<&str> {
    let word = word.split_once("://").map_or(word, |(_, rest)| rest);
    let word = word.split('/').next()?;
    let word = word.rsplit('@').next()?.trim_end_matches([':', '.']);
    if let Some(ipv6) = word.strip_prefix('[') {
        return ipv6.split(']').next();
    }
    if word.parse::<IpAddr>().is_ok() {
        return Some(word);
    }
    word.split(':').next().filter(|host| !host.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn found(line: &str) -> Option<String> {
        unreachable(&["Installing".into(), line.into(), "exit code: 1".into()], "").await
    }

    #[tokio::test]
    async fn the_failed_command_names_the_address() {
        let error = "process \"/bin/sh -c wget http://10.0.0.5/x\" did not complete: exit code: 1";
        let with = async |line: &str| unreachable(&[line.into()], error).await;
        assert_eq!(with("wget: download timed out").await.as_deref(), Some("10.0.0.5"));
        // Another reason, or another address.
        assert_eq!(with("wget: server returned error: HTTP/1.1 404").await, None);
        assert_eq!(with("dial tcp 1.1.1.1:443: i/o timeout").await, None);
        let error = "failed to do request: dial tcp 10.0.0.5:443: i/o timeout";
        assert_eq!(unreachable(&[], error).await.as_deref(), Some("10.0.0.5"));
    }

    #[tokio::test]
    async fn a_private_address_is_named() {
        for (line, address) in [
            ("npm error connect ETIMEDOUT 10.0.0.5:4873", "10.0.0.5"),
            ("curl: (7) Failed to connect to 192.168.1.9 port 80 after 2 ms", "192.168.1.9"),
            ("dial tcp 172.16.0.1:443: i/o timeout", "172.16.0.1"),
            ("GET http://user:pw@10.0.0.5:4873/left-pad: timed out", "10.0.0.5"),
            ("Could not connect to 169.254.169.254:80 (169.254.169.254).", "169.254.169.254"),
            ("connect to [fd00::1]:80 failed: No route to host", "fd00::1"),
        ] {
            assert_eq!(found(line).await.as_deref(), Some(address), "{line}");
        }
    }

    #[tokio::test]
    async fn other_failures_are_left_alone() {
        for line in [
            "connect ECONNREFUSED 127.0.0.1:5432",
            "lookup nothing.invalid on 127.0.0.11:53: i/o timeout",
            "dial tcp 1.1.1.1:443: i/o timeout",
            "using the database at 10.0.0.5",
            "request to http://nothing.invalid/x timed out",
        ] {
            assert_eq!(found(line).await, None, "{line}");
        }
    }
}
