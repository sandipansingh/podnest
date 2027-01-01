//! Domains for programs that Podnest does not run.
//!
//! The web server connects from inside this server, past its firewall. So before it hears of an
//! address, this looks whether the address belongs to the server itself, to a network of Docker or
//! to another server of this install. What is refused or cannot be looked at shows a page instead.
//! While nobody has such a domain, nothing here runs.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig},
    query_parameters::ListNetworksOptions,
};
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
use tokio::{sync::Mutex, time::timeout};

use crate::{
    Engine, domains,
    host::beside,
    network,
    routes::{Site, SiteTarget, StaticPage},
    work::{Every, Handler},
};

/// The server's own addresses change rarely, and asking for them starts a small container.
const KEPT: Duration = Duration::from_secs(10 * 60);
const LIMIT: Duration = Duration::from_secs(30);
const DNS_LIMIT: Duration = Duration::from_secs(5);
const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

const NOT_LOOKED: &str = "Podnest could not look which addresses this server has, so nobody gets in. \
                          It tries again every minute.";

/// What was found last. Every change of every app asks for it, and must not wait for the DNS.
#[derive(Default)]
pub(crate) struct Memory(Mutex<Option<Found>>);

struct Found {
    at: Instant,
    /// The addresses of the server.
    own: HashSet<Ipv4Addr>,
    /// Where the names of this server and of the others lead.
    names: HashMap<String, Vec<Ipv4Addr>>,
}

inventory::submit! {
    Every { name: "outside_sites", seconds: 60, run: |engine| Box::pin(async move { look(&engine, None).await }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: APPLY,
        run: |engine, job, _| Box::pin(async move {
            // First who gets in, which must not wait for the DNS.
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
    async fn read(engine: &Engine) -> Result<Self> {
        let docker = engine.caddy(LOCAL_SERVER).await?.docker()?;
        let networks = docker.list_networks(None::<ListNetworksOptions>).await.internal()?;
        let ranges = networks.into_iter().filter_map(|one| one.ipam?.config).flatten();
        let networks = ranges.filter_map(|one| one.subnet).map(|range| network::ends(&range));
        let networks = networks.collect::<Result<_>>()?;

        let rows = servers::Entity::find().filter(servers::Column::Host.is_not_null());
        let rows = rows.all(engine.cx.db.read()).await?;

        let mut memory = engine.outside_sites.0.lock().await;
        let mut found = match memory.take().filter(|found| found.at.elapsed() < KEPT) {
            Some(found) => found,
            None => Found {
                own: own_addresses(engine, &docker).await?,
                names: HashMap::new(),
                at: Instant::now(),
            },
        };
        let mut own = found.own.clone();
        // Behind the router of a provider, the public address is not on the server itself.
        if let Some(name) = &engine.config.dashboard_domain {
            own.extend(found.addresses_of(engine, name).await);
        }
        let mut others = HashSet::new();
        for host in rows.into_iter().filter_map(|row| row.host) {
            others.extend(found.addresses_of(engine, &host).await);
        }
        *memory = Some(found);
        Ok(Self { own, networks, servers: others })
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

impl Found {
    async fn addresses_of(&mut self, engine: &Engine, host: &str) -> Vec<Ipv4Addr> {
        if let Ok(ip) = host.parse() {
            return v4(vec![ip]).collect();
        }
        if let Some(known) = self.names.get(host) {
            return known.clone();
        }
        let asked = timeout(DNS_LIMIT, engine.outside.dns.addresses(host)).await;
        let found: Vec<_> =
            v4(asked.ok().and_then(|found| found.ok()).unwrap_or_default()).collect();
        self.names.insert(host.to_owned(), found.clone());
        found
    }
}

/// All addresses of the server. `engine` is in a network of its own and does not see them, so a
/// small container without any rights reads them in the server's network.
async fn own_addresses(engine: &Engine, docker: &Docker) -> Result<HashSet<Ipv4Addr>> {
    engine.host(LOCAL_SERVER).await?.pull_image(beside::IMAGE).await?;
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
    let helper = beside::Helper::new(docker, new_id("podnest-own-addresses"));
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
    let forbidden = Forbidden::read(engine).await;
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
    let mut due = Vec::new();
    for (one, site) in area::all(db).await? {
        let state = area::state(db, &one).await?;
        if id.map_or_else(|| is_due(&one, &state, now), |id| id == one) {
            due.push((one, site, state));
        }
    }
    if due.is_empty() {
        return Ok(());
    }
    let forbidden = Forbidden::read(engine).await;
    let mut new = false;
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
