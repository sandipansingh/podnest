//! How visits go from Caddy's old config to the new one without a loss.
//!
//! For a new config, Caddy opens new servers and closes the old ones. A server that closes drops
//! each HTTP/1.1 connection whose first request did not arrive yet, without an answer. It cannot
//! be told to take no new ones before that. So each config also listens on two ports that the one
//! before does not have:
//! 1. As soon as the new one listens there, a rule in the network of Caddy's container sends new
//!    connections to it. That is `handover.sh`.
//! 2. The old one still has `DELAY` to answer the connections it has. It tells each one to close.
//! 3. When the old one is gone, the rule goes too. The usual ports belong to the new one alone.
//!
//! Where the server does not allow the rule, visits work too, but some of those that start during a
//! change get no answer.

use std::time::Duration;

use anyhow::{Context, bail};
use bollard::Docker;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::timeout,
};

use crate::host::{BoxRead, lead_visitors};

/// Long enough for a visitor far away to send the first request, also with HTTPS.
const DELAY: &str = "2s";
const SCRIPT: &str = include_str!("handover.sh");
/// Its container may have to be downloaded first.
const STARTS_WITHIN: Duration = Duration::from_secs(20);
const ENDS_WITHIN: Duration = Duration::from_secs(10);

/// The second ports for 80 and 443. Two configs after each other never have the same ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ports {
    A,
    B,
}

impl Ports {
    fn beside(self, usual: u16) -> u16 {
        match self {
            Self::A => 10_000 + usual,
            Self::B => 11_000 + usual,
        }
    }

    pub(super) fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    /// Those that this config has.
    pub(super) fn of(config: &Value) -> Option<Self> {
        let servers = config["apps"]["http"]["servers"].as_object()?;
        let has = |ports: &Self| {
            let address = json!(format!(":{}", ports.beside(80)));
            servers
                .values()
                .any(|one| one["listen"].as_array().is_some_and(|l| l.contains(&address)))
        };
        [Self::A, Self::B].into_iter().find(has)
    }

    /// Adds them to a config with only the usual ones.
    pub(super) fn add_to(self, config: &mut Value) {
        let http = &mut config["apps"]["http"];
        // Caddy waits only if an address goes away, which these always do.
        http["shutdown_delay"] = json!(DELAY);
        for server in ["main", "plain"] {
            let Some(server) = http["servers"].get_mut(server) else { continue };
            for usual in [80, 443] {
                if server["listen"] == json!([format!(":{usual}")]) {
                    let second = format!(":{}", self.beside(usual));
                    server["listen"] = json!([format!(":{usual}"), second]);
                    // Caddy itself decides by the port whether a server speaks HTTPS, and only if
                    // it has no other ones.
                    if usual == 80 {
                        server["automatic_https"] = json!({ "disable": true });
                    } else {
                        server["tls_connection_policies"] = json!([{}]);
                    }
                    if usual == 443 && server.get("protocols").is_none() {
                        // The rule is for TCP, and nobody may be told this port for HTTP/3.
                        server["listen_protocols"] = json!([null, ["h1", "h2"]]);
                    }
                }
            }
        }
    }

    /// What `handover.sh` needs to lead visitors to `config`, which has these ports.
    fn words(self, config: &Value) -> Vec<String> {
        let servers = &config["apps"]["http"]["servers"];
        let has = |usual: &u16| {
            let address = json!(format!(":{usual}"));
            ["main", "plain"].iter().any(|server| servers[*server]["listen"][0] == address)
        };
        let pairs = [80, 443].into_iter().filter(has);
        let pairs = pairs.map(|usual| format!("{usual}:{}", self.beside(usual)));
        std::iter::once(self.other().beside(80).to_string()).chain(pairs).collect()
    }
}

/// One that waits for the new config.
pub(super) struct Handover {
    said: BufReader<BoxRead>,
}

impl Handover {
    /// `config` comes next, with these ports, and the one that Caddy has now has the other ones.
    pub(super) async fn prepare(
        docker: &Docker,
        container: &str,
        config: &Value,
        ports: Ports,
    ) -> anyhow::Result<Self> {
        let start = async {
            let said = lead_visitors(docker, container, SCRIPT, &ports.words(config)).await?;
            let mut said = BufReader::new(said);
            let mut line = String::new();
            while said.read_line(&mut line).await? > 0 {
                if line.ends_with("ready\n") {
                    return Ok(Self { said });
                }
            }
            let why: String = line.trim().chars().filter(|c| !c.is_control()).take(300).collect();
            bail!("it said: {why}")
        };
        timeout(STARTS_WITHIN, start).await.context("it took too long")?
    }

    /// Waits until nothing leads to the second ports any more. Only after Caddy took the config.
    pub(super) async fn end(mut self) {
        let mut said = Vec::new();
        let all = timeout(ENDS_WITHIN, self.said.read_to_end(&mut said)).await;
        if !matches!(all, Ok(Ok(_))) || !said.is_empty() {
            let said = String::from_utf8_lossy(&said);
            tracing::warn!("leading visitors to Caddy's new config ended with {all:?}: {said}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(servers: Value) -> Value {
        json!({ "apps": { "http": { "servers": servers } } })
    }

    #[test]
    fn the_next_config_never_has_the_same_second_ports() {
        let usual = config(json!({
            "main": { "listen": [":443"], "protocols": ["h1", "h2"] },
            "plain": { "listen": [":80"] },
            "copies-0-1": { "listen": ["127.0.0.1:20000"] }
        }));
        assert_eq!(Ports::of(&usual), None);
        let [mut a, mut b] = [usual.clone(), usual];
        Ports::A.add_to(&mut a);
        Ports::B.add_to(&mut b);
        assert_eq!((Ports::of(&a), Ports::of(&b)), (Some(Ports::A), Some(Ports::B)));
        assert_eq!(a["apps"]["http"]["servers"]["main"]["listen"], json!([":443", ":10443"]));
        assert_eq!(
            a["apps"]["http"]["servers"]["copies-0-1"]["listen"],
            json!(["127.0.0.1:20000"])
        );
        assert_eq!(Ports::B.words(&b), ["10080", "80:11080", "443:11443"]);
    }

    #[test]
    fn nobody_is_told_the_second_port_for_http3() {
        let mut made = config(json!({
            "main": { "listen": [":443"] }, "plain": { "listen": [":80"] }
        }));
        Ports::A.add_to(&mut made);
        let servers = &made["apps"]["http"]["servers"];
        assert_eq!(servers["main"]["listen_protocols"], json!([null, ["h1", "h2"]]));
        assert!(servers["plain"].get("listen_protocols").is_none());
    }

    #[test]
    fn without_https_there_is_one_pair() {
        let mut made = config(json!({ "main": { "listen": [":80"] } }));
        Ports::A.add_to(&mut made);
        assert_eq!(Ports::A.words(&made), ["11080", "80:10080"]);
    }
}
