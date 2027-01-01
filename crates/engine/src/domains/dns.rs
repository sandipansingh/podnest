//! What the DNS says about a name right now.
//!
//! Usual DNS servers remember for up to an hour that a name did not exist. People add a domain
//! first and its record a minute later, so this asks the servers that hold the domain instead.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use hickory_resolver::{
    Resolver, TokioResolver,
    config::{LookupIpStrategy, NameServerConfig, ResolveHosts, ResolverConfig, ResolverOpts},
    net::{NetError, runtime::TokioRuntimeProvider},
    proto::rr::{RData, RecordType},
};
use tokio::time::timeout;

use super::place::is_public;

const TIMEOUT: Duration = Duration::from_secs(3);
/// For everything that one question needs.
const ALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Of a domain's own servers. They all say the same.
const MOST_SERVERS: usize = 3;

/// The servers did not answer, or with an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Silent;

type Found<T> = Result<Vec<T>, Silent>;

#[derive(Clone, Debug)]
pub struct Dns {
    /// Empty means the ones of this computer.
    usual: Option<SocketAddr>,
    /// Where the servers of a domain listen.
    port: u16,
}

impl Default for Dns {
    fn default() -> Self {
        Self { usual: None, port: 53 }
    }
}

impl Dns {
    /// Asks only this server. For tests.
    #[doc(hidden)]
    pub fn only(server: SocketAddr) -> Self {
        Self { usual: Some(server), port: server.port() }
    }

    /// Empty if the name has none.
    pub async fn addresses(&self, host: &str) -> Found<IpAddr> {
        let (four, six) =
            tokio::join!(self.find(host, RecordType::A), self.find(host, RecordType::AAAA));
        let address = |data: RData| match data {
            RData::A(ip) => Some(IpAddr::V4(ip.0)),
            RData::AAAA(ip) => Some(IpAddr::V6(ip.0)),
            _ => None,
        };
        let mut all: Vec<IpAddr> = four?.into_iter().chain(six?).filter_map(address).collect();
        all.sort();
        all.dedup();
        Ok(all)
    }

    /// Whether the domain lets Let's Encrypt make a certificate, or ZeroSSL if that is asked too.
    /// A name without a rule of its own has the one of the name above it. Yes, if it takes too long
    /// to find out.
    pub async fn allows_certificate(&self, host: &str, zerossl_too: bool) -> bool {
        timeout(ALL_TIMEOUT, self.finds_no_ban(host, zerossl_too)).await.unwrap_or(true)
    }

    async fn finds_no_ban(&self, host: &str, zerossl_too: bool) -> bool {
        for name in above(host) {
            let Ok(rules) = self.find(name, RecordType::CAA).await else { return true };
            let issuers: Vec<String> = rules
                .iter()
                .filter_map(|rule| match rule {
                    RData::CAA(rule) if rule.tag.eq_ignore_ascii_case("issue") => {
                        Some(String::from_utf8_lossy(&rule.value).to_lowercase())
                    }
                    _ => None,
                })
                .collect();
            if !issuers.is_empty() {
                let asked = |text: &String| {
                    let name = text.split(';').next().unwrap_or_default().trim();
                    // ZeroSSL's certificates come from Sectigo.
                    name == "letsencrypt.org" || (zerossl_too && name == "sectigo.com")
                };
                return issuers.iter().any(asked);
            }
        }
        true
    }

    /// Whether all servers of the domain have this TXT record. They do not learn it at once.
    pub async fn says_everywhere(&self, host: &str, text: &str) -> bool {
        let says = |found: Found<RData>| {
            let same = |data: &RData| match data {
                RData::TXT(data) => data.txt_data.concat() == text.as_bytes(),
                _ => false,
            };
            found.is_ok_and(|all| all.iter().any(same))
        };
        let look = async {
            let usual = self.usual()?;
            let own = self.servers_of(&usual, host).await;
            if own.is_empty() {
                return Ok(says(ask(&usual, host, RecordType::TXT).await));
            }
            for server in own {
                let server = build(self.at(&[server]))?;
                if !says(ask(&server, host, RecordType::TXT).await) {
                    return Ok(false);
                }
            }
            Ok::<_, Silent>(true)
        };
        matches!(timeout(ALL_TIMEOUT, look).await, Ok(Ok(true)))
    }

    /// Whether one of its TXT records is this text.
    pub async fn says(&self, host: &str, text: &str) -> bool {
        let same = |data: &RData| match data {
            RData::TXT(data) => data.txt_data.concat() == text.as_bytes(),
            _ => false,
        };
        self.find(host, RecordType::TXT).await.is_ok_and(|all| all.iter().any(same))
    }

    async fn find(&self, host: &str, kind: RecordType) -> Found<RData> {
        timeout(ALL_TIMEOUT, self.look(host, kind)).await.unwrap_or(Err(Silent))
    }

    async fn look(&self, host: &str, kind: RecordType) -> Found<RData> {
        let usual = self.usual()?;
        let own = self.servers_of(&usual, host).await;
        if !own.is_empty() {
            let own = build(self.at(&own))?;
            match ask(&own, host, kind).await {
                Ok(found) if !found.is_empty() => return Ok(found),
                // An alias leads to a name that other servers hold.
                Ok(_) if ask(&own, host, RecordType::CNAME).await.is_ok_and(|to| to.is_empty()) => {
                    return Ok(Vec::new());
                }
                _ => {}
            }
        }
        ask(&usual, host, kind).await
    }

    /// The servers that hold the domain of this name.
    async fn servers_of(&self, usual: &TokioResolver, host: &str) -> Vec<IpAddr> {
        for name in above(host) {
            let Ok(names) = ask(usual, name, RecordType::NS).await else { return Vec::new() };
            let mut servers = Vec::new();
            for server in names.into_iter().take(MOST_SERVERS) {
                let RData::NS(server) = server else { continue };
                if let Ok(found) = usual.lookup_ip(server.0).await {
                    // Nobody may use this to ask around in the server's own network.
                    let good = |ip: &IpAddr| self.usual.is_some() || is_public(*ip);
                    servers.extend(found.iter().find(good));
                }
            }
            if !servers.is_empty() {
                return servers;
            }
        }
        Vec::new()
    }

    fn usual(&self) -> Result<TokioResolver, Silent> {
        match self.usual {
            Some(server) => build(self.at(&[server.ip()])),
            None => {
                let mut usual = Resolver::builder_tokio().map_err(|error| {
                    tracing::warn!("the DNS settings of this computer cannot be read: {error}");
                    Silent
                })?;
                set(usual.options_mut());
                usual.build().map_err(|_| Silent)
            }
        }
    }

    fn at(&self, servers: &[IpAddr]) -> ResolverConfig {
        let server = |ip: &IpAddr| {
            let mut server = NameServerConfig::udp_and_tcp(*ip);
            server.trust_negative_responses = true;
            for connection in &mut server.connections {
                connection.port = self.port;
            }
            server
        };
        ResolverConfig::from_name_servers(servers.iter().map(server).collect())
    }
}

fn build(config: ResolverConfig) -> Result<TokioResolver, Silent> {
    let mut own = Resolver::builder_with_config(config, TokioRuntimeProvider::default());
    set(own.options_mut());
    own.build().map_err(|_| Silent)
}

fn set(options: &mut ResolverOpts) {
    options.timeout = TIMEOUT;
    options.attempts = 2;
    // Each question is asked anew.
    options.cache_size = 0;
    options.use_hosts_file = ResolveHosts::Never;
    options.ip_strategy = LookupIpStrategy::Ipv4thenIpv6;
}

async fn ask(resolver: &TokioResolver, host: &str, kind: RecordType) -> Found<RData> {
    match resolver.lookup(format!("{host}."), kind).await {
        Ok(found) => {
            let all = found.answers().iter().filter(|record| record.record_type() == kind);
            Ok(all.map(|record| record.data.clone()).collect())
        }
        Err(error) if error.is_nx_domain() || error.is_no_records_found() => Ok(Vec::new()),
        Err(error) => {
            say(host, kind, &error);
            Err(Silent)
        }
    }
}

fn say(host: &str, kind: RecordType, error: &NetError) {
    tracing::debug!("asking for {kind} of {host}: {error}");
}

/// `a.shop.com`, then `shop.com`. An ending such as `com` alone is nobody's.
pub(super) fn above(host: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(host), |name| name.split_once('.').map(|(_, rest)| rest))
        .take_while(|name| name.contains('.'))
}
