//! How visits go from Caddy's old config to the new one without a loss.
//!
//! For a new config, Caddy opens new servers and closes the old ones. A server that closes drops
//! each HTTP/1.1 connection whose first request did not arrive yet, without an answer. So:
//! 1. From the moment the new servers listen, they get all new connections. Caddy's old and new
//!    sockets listen on the same ports then, and the program in `newest/` has told Linux to take the
//!    newest. It runs in Caddy's container as Caddy's own user, and needs no right that Caddy lacks.
//! 2. The old servers go on for `DELAY` and answer the connections they have. They tell each one to
//!    close, see `close_if_asked`. Caddy only waits if an address goes away with them. So each server
//!    has a second one that nobody uses, and that is never the same in two configs after each other.
//!
//! Without the program, visits work too, but the old servers get some of the new connections until
//! the end, and those are lost that did not ask by then.

use anyhow::{Context, ensure};
use bollard::{Docker, body_full, query_parameters::UploadToContainerOptionsBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::targets;

/// Long enough for a visitor far away to send the first request, also with HTTPS.
const DELAY: &str = "2s";

/// Made by `build.rs`, for the kind of processor that `engine` runs on.
const PROGRAM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/newest"));
/// Runs it for each port for visitors that Caddy listens on, for the kind of socket that Caddy has.
/// A port that is not there yet has no old server either.
const SCRIPT: &str = r#"[ -x "$0" ] || exit 127
for port in 80 443; do
  end=$(printf %04X $port)
  for kind in "6 tcp6 0\{32\}" "4 tcp 0\{8\}"; do
    set -- $kind
    grep -q "^ *[0-9]*: $3:$end $3:0000 0A " /proc/net/$2 2>/dev/null || continue
    "$0" $1 $port || exit
    break
  done
done"#;
const MISSING: i64 = 127;

/// The second address of each server. Two configs after each other never have the same ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Second {
    A,
    B,
}

impl Second {
    fn address(self, usual: u16) -> String {
        let start = match self {
            Self::A => 10_000,
            Self::B => 11_000,
        };
        // Only Caddy's own container reaches it.
        format!("127.0.0.1:{}", start + usual)
    }

    pub(super) fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    /// The ones that this config has.
    pub(super) fn of(config: &Value) -> Option<Self> {
        let servers = config["apps"]["http"]["servers"].as_object()?;
        let has = |second: &Self| {
            let address = json!(second.address(80));
            servers
                .values()
                .any(|one| one["listen"].as_array().is_some_and(|l| l.contains(&address)))
        };
        [Self::A, Self::B].into_iter().find(has)
    }

    /// Adds them to a config with only the usual ones.
    pub(super) fn add_to(self, config: &mut Value) {
        let http = &mut config["apps"]["http"];
        http["shutdown_delay"] = json!(DELAY);
        for server in ["main", "plain"] {
            let Some(server) = http["servers"].get_mut(server) else { continue };
            for usual in [80, 443] {
                let first = format!(":{usual}");
                if server["listen"] != json!([first]) {
                    continue;
                }
                server["listen"] = json!([first, self.address(usual)]);
                // Caddy itself decides by the port whether a server speaks HTTPS, and only if it
                // has no other ones.
                if usual == 80 {
                    server["automatic_https"] = json!({ "disable": true });
                } else {
                    server["tls_connection_policies"] = json!([{}]);
                    if server.get("protocols").is_none() {
                        // Or visitors would be told this port for HTTP/3.
                        server["listen_protocols"] = json!([null, ["h1", "h2"]]);
                    }
                }
            }
        }
    }
}

/// For how long the program does not have to run again: until Caddy's container starts again, or
/// listens on other ports.
pub(super) async fn valid_for(
    docker: &Docker,
    container: &str,
    current: &Value,
) -> anyhow::Result<String> {
    let state = docker.inspect_container(container, None).await?;
    let started = state.state.and_then(|state| state.started_at).context("it does not run")?;
    let servers = &current["apps"]["http"]["servers"];
    let ports = ["main", "plain"].map(|server| servers[server]["listen"][0].to_string());
    Ok(format!("{:?} {started} {ports:?}", state.id))
}

/// From here on, of all servers in this Caddy that listen on the same port, the newest gets the new
/// connections. Doing it again changes nothing, but a visit in that moment may be lost where
/// Caddy's container lacks `net.ipv4.tcp_migrate_req=1`.
pub(super) async fn prefer_the_newest(docker: &Docker, container: &str) -> anyhow::Result<()> {
    // By its content, so that one of another version is never taken for it.
    let sum: String = Sha256::digest(PROGRAM)[..6].iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("usr/local/bin/podnest-newest-{sum}");
    let run = async || {
        let command = ["sh", "-c", SCRIPT, &format!("/{name}")].map(str::to_owned).into();
        targets::exec(docker, container, command, Vec::new(), targets::SHORT).await
    };
    let mut done = run().await?;
    if done.0 == MISSING {
        // It belongs to root, so Caddy cannot change it.
        let mut tar = tar::Builder::new(Vec::new());
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o755);
        file.set_size(PROGRAM.len() as u64);
        tar.append_data(&mut file, &name, PROGRAM)?;
        let options = UploadToContainerOptionsBuilder::default().path("/").build();
        let body = body_full(tar.into_inner()?.into());
        docker.upload_to_container(container, Some(options), body).await.context("sending it")?;
        done = run().await?;
    }
    let said: String = done.1.chars().filter(|c| !c.is_control()).take(200).collect();
    ensure!(done.0 == 0, "it ended with {}: {said}", done.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(servers: Value) -> Value {
        json!({ "apps": { "http": { "servers": servers } } })
    }

    #[test]
    fn the_next_config_never_has_the_same_second_addresses() {
        let usual = config(json!({
            "main": { "listen": [":443"], "protocols": ["h1", "h2"] },
            "plain": { "listen": [":80"] },
            "copies-0-1": { "listen": ["127.0.0.1:20000"] }
        }));
        assert_eq!(Second::of(&usual), None);
        let [mut a, mut b] = [usual.clone(), usual];
        Second::A.add_to(&mut a);
        Second::B.add_to(&mut b);
        assert_eq!((Second::of(&a), Second::of(&b)), (Some(Second::A), Some(Second::B)));
        let servers = &a["apps"]["http"]["servers"];
        assert_eq!(servers["main"]["listen"], json!([":443", "127.0.0.1:10443"]));
        assert_eq!(servers["copies-0-1"]["listen"], json!(["127.0.0.1:20000"]));
        // Otherwise one without a site would speak HTTP at the port for HTTPS, and the other one
        // HTTPS at its second address.
        assert_eq!(servers["main"]["tls_connection_policies"], json!([{}]));
        assert_eq!(servers["plain"]["automatic_https"], json!({ "disable": true }));
    }

    #[test]
    fn nobody_is_told_the_second_address_for_http3() {
        let mut made = config(json!({
            "main": { "listen": [":443"] }, "plain": { "listen": [":80"] }
        }));
        Second::A.add_to(&mut made);
        let servers = &made["apps"]["http"]["servers"];
        assert_eq!(servers["main"]["listen_protocols"], json!([null, ["h1", "h2"]]));
        assert!(servers["plain"].get("listen_protocols").is_none());
    }
}
