//! Domains for programs that Podnest does not run.
//!
//! The web server connects from inside this server, past its firewall. So before it hears of an
//! address, this looks whether the address belongs to the server itself, to a network of Docker or
//! to another server of this install. What is refused or cannot be looked at shows a page instead.
//! While nobody has such a domain, nothing here runs.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, Ipv4Addr},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::anyhow;
use bollard::{
    models::{ContainerCreateBody, HostConfig},
    query_parameters::ListNetworksOptions,
};
use futures_util::future::join_all;
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        outside_sites::{self as area, APPLY, OutsideSite, Scheme, State},
        site_rules::Rules,
    },
};
use podnest_core::{OrInternal, Result, created_at_ms, new_id};
use podnest_db::{
    entities::servers,
    queue::JobKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::time::timeout;

use crate::{
    Engine, domains,
    host::beside,
    network,
    routes::{Site, SiteTarget, StaticPage},
    work::{Every, Handler},
};

/// The server's own addresses change rarely, and asking for them starts a small container.
const KEPT: i64 = 10 * MINUTE;
const LIMIT: Duration = Duration::from_secs(30);
const PULL_LIMIT: Duration = Duration::from_secs(60);
const DNS_LIMIT: Duration = Duration::from_secs(5);
const DOCKER_LIMIT: Duration = Duration::from_secs(5);
const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

const NOT_LOOKED: &str = "Podnest does not know yet which addresses this server and the others have, so nobody \
                          gets in. It tries again every minute.";

/// What was found last. Only `look` asks for it again. Every change of every app builds the routes
/// from it, and must not wait for the DNS or for a download.
#[derive(Default)]
pub(crate) struct Memory(Mutex<Known>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Known {
    /// Not asked again before this.
    until: i64,
    /// The addresses of the server. `None` if nobody could read them yet.
    own: Option<HashSet<Ipv4Addr>>,
    /// Where the names of this server and of the others lead. One without an answer is not here.
    names: HashMap<String, Vec<Ipv4Addr>>,
}

impl Known {
    fn has_all(&self, names: &HashSet<String>) -> bool {
        self.own.is_some() && names.iter().all(|name| self.names.contains_key(name))
    }

    /// Takes over what is new. `None` stands for no answer: then the last one still counts, because
    /// an empty one would open what it closed.
    fn learn(
        &mut self,
        own: Option<HashSet<Ipv4Addr>>,
        names: Vec<(String, Option<Vec<Ipv4Addr>>)>,
    ) {
        self.own = own.or(self.own.take());
        let mut before = std::mem::take(&mut self.names);
        for (name, found) in names {
            if let Some(found) = found.or_else(|| before.remove(&name)) {
                self.names.insert(name, found);
            }
        }
    }
}

inventory::submit! {
    Every { name: "outside_sites", seconds: 15, run: |engine| Box::pin(async move { look(&engine, None).await }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: APPLY,
        run: |engine, job, _| Box::pin(async move {
            // First who gets in, which waits for nothing outside.
            engine.apply_routes(LOCAL_SERVER).await?;
            look(&engine, job.payload["site_id"].as_str()).await
        }),
    }
}

/// What the web server of this server must never connect to for visitors.
struct Forbidden {
    /// The server itself.
    own: HashSet<Ipv4Addr>,
    /// The networks of Docker, as their first and last address.
    networks: Vec<(u32, u32)>,
    /// The other servers of this install, where apps of any team can have an open port.
    servers: HashSet<Ipv4Addr>,
}

impl Forbidden {
    /// From what is known. It fails if anything of it is missing, and then no site is open.
    async fn now(engine: &Engine) -> Result<Self> {
        let hosts = Hosts::read(engine).await?;
        let known = engine.outside_sites.known().clone();
        let Some(mut own) = known.own.clone().filter(|_| known.has_all(&hosts.names())) else {
            return Err(anyhow!("not all addresses of the servers are known yet").into());
        };
        // Behind the router of a provider, the public address is not on the server itself.
        let of = |host: &String| known.names.get(host).cloned().unwrap_or_default();
        own.extend(hosts.own.iter().flat_map(of));
        let mut servers: HashSet<Ipv4Addr> = hosts.others.iter().flat_map(of).collect();
        servers.extend(hosts.addresses);

        // Docker makes new ones all the time, so these are never remembered.
        let docker = engine.caddy(LOCAL_SERVER).await?.docker()?;
        let networks = docker.list_networks(None::<ListNetworksOptions>);
        let networks = timeout(DOCKER_LIMIT, networks).await.internal()?.internal()?;
        let ranges = networks.into_iter().filter_map(|one| one.ipam?.config).flatten();
        let networks = ranges.filter_map(|one| one.subnet).map(|range| network::ends(&range));
        Ok(Self { own, networks: networks.collect::<Result<_>>()?, servers })
    }

    /// Why no visitor may get there, for people.
    fn why(&self, site: &OutsideSite) -> Option<&'static str> {
        if let Some(why) = area::refused(site.address, site.port) {
            return Some(why);
        }
        let number = u32::from(site.address);
        if self.own.contains(&site.address) {
            Some(
                "This is an address of this server itself, where Podnest and the apps of all teams \
                 run. Enter the address of another machine.",
            )
        } else if self.networks.iter().any(|(first, last)| (*first..=*last).contains(&number)) {
            Some(
                "This address is in a network of Docker on this server. Enter the address of \
                 another machine.",
            )
        } else if self.servers.contains(&site.address) {
            Some(
                "This is a server of this Podnest, where apps of all teams run. For an app there, \
                 add a domain to the app.",
            )
        } else {
            None
        }
    }
}

fn v4(addresses: Vec<IpAddr>) -> impl Iterator<Item = Ipv4Addr> {
    addresses.into_iter().filter_map(|ip| match ip.to_canonical() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    })
}

/// What has to be known about this server and the others.
struct Hosts {
    /// The name of the dashboard.
    own: Option<String>,
    /// The names of the other servers.
    others: Vec<String>,
    /// Those that are an address already.
    addresses: Vec<Ipv4Addr>,
}

impl Hosts {
    async fn read(engine: &Engine) -> Result<Self> {
        let rows = servers::Entity::find().filter(servers::Column::Host.is_not_null());
        let rows = rows.all(engine.cx.db.read()).await?;
        let (mut others, mut addresses) = (Vec::new(), Vec::new());
        for host in rows.into_iter().filter_map(|row| row.host) {
            match host.parse() {
                Ok(ip) => addresses.extend(v4(vec![ip])),
                Err(_) => others.push(host),
            }
        }
        Ok(Self { own: engine.config.dashboard_domain.clone(), others, addresses })
    }

    fn names(&self) -> HashSet<String> {
        self.own.iter().chain(&self.others).cloned().collect()
    }
}

impl Memory {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks again if it is time, or if something is missing. Says whether the answer is another one.
    async fn refresh(&self, engine: &Engine) -> Result<bool> {
        let names = Hosts::read(engine).await?.names();
        let now = engine.cx.clock.now_ms();
        let before = self.known().clone();
        let is_new = names.iter().any(|name| !before.names.contains_key(name));
        if now < before.until && !is_new {
            return Ok(false);
        }
        let own = async {
            if now < before.until {
                return None;
            }
            let found = own_addresses(engine).await;
            found.inspect_err(|error| tracing::warn!("outside sites: {error:?}")).ok()
        };
        let ask = |name: String| async move {
            let found = timeout(DNS_LIMIT, engine.outside.dns.addresses(&name)).await;
            let found = found.ok().and_then(|found| found.ok());
            (name, found.map(|found| v4(found).collect()))
        };
        let (own, found) = tokio::join!(own, join_all(names.iter().cloned().map(ask)));
        let is_whole =
            (own.is_some() || now < before.until) && found.iter().all(|(_, one)| one.is_some());

        let mut known = self.known();
        known.learn(own, found);
        known.until = now + if is_whole { KEPT } else { MINUTE };
        Ok((&known.own, &known.names) != (&before.own, &before.names))
    }
}

/// All addresses of the server. `engine` is in a network of its own and does not see them, so a
/// small container without any rights reads them in the server's network.
async fn own_addresses(engine: &Engine) -> Result<HashSet<Ipv4Addr>> {
    let docker = engine.caddy(LOCAL_SERVER).await?.docker()?;
    let host = engine.host(LOCAL_SERVER).await?;
    timeout(PULL_LIMIT, host.pull_image(beside::IMAGE)).await.internal()??;
    let body = ContainerCreateBody {
        image: Some(beside::IMAGE.into()),
        cmd: Some(vec!["cat".into(), "/proc/net/fib_trie".into()]),
        user: Some("65534:65534".into()),
        labels: Some([("dev.podnest.part".to_owned(), "own-addresses".to_owned())].into()),
        host_config: Some(HostConfig {
            network_mode: Some("host".into()),
            readonly_rootfs: Some(true),
            memory: Some(32 * 1024 * 1024),
            memory_swap: Some(32 * 1024 * 1024),
            pids_limit: Some(32),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let helper = beside::Helper::new(&docker, new_id("podnest-own-addresses"));
    let result = timeout(LIMIT, beside::run_to_end(&helper, body)).await;
    helper.end().await;
    let output = result.internal()??;
    let own = local_addresses(&String::from_utf8_lossy(&output.out));
    // Every machine has 127.0.0.1. Without it, this was not the list.
    if output.exit_code != 0 || !own.contains(&Ipv4Addr::LOCALHOST) {
        return Err(anyhow!("the addresses of this server cannot be read").into());
    }
    Ok(own)
}

/// Reads Linux's own list. An address comes first, and below it what it is:
///
/// ```text
///            |-- 192.168.1.5
///               /32 host LOCAL
/// ```
fn local_addresses(list: &str) -> HashSet<Ipv4Addr> {
    let (mut own, mut last) = (HashSet::new(), None::<Ipv4Addr>);
    for line in list.lines() {
        if let Some((_, address)) = line.split_once("|-- ") {
            last = address.trim().parse().ok();
        } else if line.trim().starts_with("/32 ") && line.trim().ends_with(" LOCAL") {
            own.extend(last);
        }
    }
    own
}

/// The sites for the web server of this server. They stand behind no rules, because those belong to
/// services.
pub(crate) async fn sites(engine: &Engine) -> Result<Vec<Site>> {
    let db = engine.cx.db.read();
    let all = area::all(db).await?;
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let forbidden = Forbidden::now(engine).await;
    if let Err(error) = &forbidden {
        tracing::error!("the sites outside of Podnest are closed: {error:?}");
    }
    let mut sites = Vec::new();
    for (id, site) in all {
        if !area::state(db, &id).await?.active {
            continue;
        }
        let is_open = forbidden.as_ref().is_ok_and(|forbidden| forbidden.why(&site).is_none());
        let to = if is_open {
            SiteTarget::Outside {
                address: site.address,
                port: site.port,
                https: site.scheme == Scheme::Https,
            }
        } else {
            SiteTarget::Page(StaticPage {
                status: 503,
                title: "This site is closed".into(),
                message: "Its owner can see why in Podnest.".into(),
                refresh_seconds: None,
            })
        };
        sites.push(Site {
            host: site.host,
            path: None,
            to,
            below: Vec::new(),
            part: None,
            headers: BTreeMap::new(),
            gate: site.gate.then_some(id),
            log: None,
            sleep: None,
            rules: Rules::default(),
        });
    }
    Ok(sites)
}

/// Looks whether the names lead here and the addresses are allowed, at one or at all that are due.
pub async fn look(engine: &Engine, id: Option<&str>) -> Result<()> {
    let db = engine.cx.db.read();
    let now = engine.cx.clock.now_ms();
    let all = area::all(db).await?;
    if all.is_empty() {
        return Ok(());
    }
    // Also without a site that is due: this server or another one may have a new address.
    let mut new = engine.outside_sites.refresh(engine).await?;
    let mut due = Vec::new();
    for (one, site) in all {
        let state = area::state(db, &one).await?;
        if id.map_or_else(|| is_due(&one, &state, now), |id| id == one) {
            due.push((one, site, state));
        }
    }
    let forbidden = Forbidden::now(engine).await;
    for (id, site, before) in due {
        let refused = match &forbidden {
            Ok(forbidden) => forbidden.why(&site),
            Err(_) => Some(NOT_LOOKED),
        };
        let mut active = before.active;
        let problem = match refused {
            Some(why) => Some(why.to_owned()),
            None => {
                let name = domains::check_name(engine, &site.host).await?;
                active |= name.ok;
                name.problem
            }
        };
        new |= active && !before.active;
        let tx = engine.cx.db.begin_write().await?;
        area::save_state(&tx, &id, &State { active, problem, checked_at: now }).await?;
        tx.commit().await?;
    }
    if new { engine.apply_routes(LOCAL_SERVER).await } else { Ok(()) }
}

/// Somebody waits in the first hour.
fn is_due(id: &str, state: &State, now: i64) -> bool {
    let pause = match (state.active, &state.problem) {
        (true, None) => HOUR,
        _ if created_at_ms(id).is_some_and(|made| now - made < HOUR) => 0,
        _ => 15 * MINUTE,
    };
    now - state.checked_at >= pause
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_answer_never_counts_as_no_address() {
        let ip = |text: &str| text.parse::<Ipv4Addr>().unwrap();
        let names = HashSet::from(["a.test".to_owned()]);
        let mut known = Known::default();
        known.learn(Some([ip("192.168.1.5")].into()), vec![("a.test".into(), None)]);
        assert!(!known.has_all(&names), "so every site is closed");
        known.learn(None, vec![("a.test".into(), Some(vec![ip("10.0.0.9")]))]);
        assert!(known.has_all(&names));

        let good = known.clone();
        known.learn(None, vec![("a.test".into(), None)]);
        assert_eq!(known, good);
        known.learn(None, vec![("a.test".into(), Some(Vec::new()))]);
        assert!(known.has_all(&names) && known.names["a.test"].is_empty(), "it has none now");
        known.learn(None, Vec::new());
        assert!(known.names.is_empty(), "the server is gone");
    }

    fn site(address: &str) -> OutsideSite {
        OutsideSite {
            name: "Home".into(),
            host: "home.test".into(),
            scheme: Scheme::Http,
            address: address.parse().unwrap(),
            port: 8123,
            gate: false,
        }
    }

    #[test]
    fn the_servers_own_addresses_are_read_from_linux() {
        let list = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n     \
                    |-- 192.168.1.0\n        /24 link UNICAST\nLocal:\n     |-- 127.0.0.1\n        \
                    /32 host LOCAL\n     |-- 127.0.0.0\n        /8 host LOCAL\n     \
                    |-- 192.168.1.5\n        /32 host LOCAL\n     |-- 192.168.1.255\n        \
                    /32 link BROADCAST\n";
        let own = local_addresses(list);
        assert_eq!(own, ["127.0.0.1", "192.168.1.5"].map(|ip| ip.parse().unwrap()).into());
        assert!(local_addresses("").is_empty());
    }

    #[test]
    fn the_server_docker_and_other_servers_are_refused() {
        let forbidden = Forbidden {
            own: ["192.168.1.5".parse().unwrap()].into(),
            networks: vec![
                network::ends("172.17.0.0/16").unwrap(),
                network::ends("fd00::/64").unwrap(),
            ],
            servers: ["10.0.0.9".parse().unwrap()].into(),
        };
        for address in [
            "192.168.1.5",
            "172.17.0.1",
            "172.17.255.255",
            "10.0.0.9",
            "127.0.0.1",
            "169.254.169.254",
        ] {
            assert!(forbidden.why(&site(address)).is_some(), "{address}");
        }
        for address in ["192.168.1.6", "172.18.0.1", "10.0.0.8"] {
            assert_eq!(forbidden.why(&site(address)), None, "{address}");
        }
    }
}
