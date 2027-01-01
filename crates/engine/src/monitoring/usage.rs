//! What apps and servers use: CPU, memory, network and disk, once a minute.
//!
//! Only while the setting `monitoring.enabled` is `true`.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};

use anyhow::anyhow;
use futures_util::{StreamExt, stream};
use podnest_actions::areas::spread;
use podnest_core::{Result, new_id};
use podnest_db::{
    entities::{servers, services, usage_samples},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QuerySelect},
};
use tokio::time::timeout;

use super::{Watch, is_on, limits, servers::answers};
use crate::{
    deploy::{DEPLOY, SERVICE},
    host::{ContainerUsage, DiskSpace, ServerUsage},
};

const TIMEOUT: Duration = Duration::from_secs(20);
const SERVERS_AT_ONCE: usize = 8;
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Each row has 12 values, and SQLite takes at most 32,766 in one statement.
const ROWS_AT_ONCE: usize = 1000;

/// Docker only counts up, so what is used now is the difference to the reading before, which this
/// keeps. It is empty while monitoring is off.
#[derive(Default)]
pub struct Meter {
    /// By server.
    last: HashMap<String, Last>,
    /// What the live versions used in the last minutes. The database has only the sum of everything
    /// that runs for a service, such as old versions and one-off commands.
    recent: HashMap<Part, Vec<Used>>,
    /// What came and went for each service on all its servers, since this began to count. The
    /// counters of its containers do not fit together: each starts at another time, and a server
    /// that does not answer takes its own away for a while.
    traffic: HashMap<String, Traffic>,
}

#[derive(Default)]
struct Traffic {
    at: i64,
    net_in: u64,
    net_out: u64,
}

/// The ID of a service, and of the deploy if it is a version of an app.
type Part = (String, Option<String>);

/// What was used at one time.
#[derive(Clone, Copy)]
pub(super) struct Used {
    pub at: i64,
    pub cpu_milli: i64,
    pub memory_bytes: i64,
}

/// What a container counted so far.
#[derive(Clone, Copy, Default)]
struct Counted {
    cpu_ns: u64,
    net_in: u64,
    net_out: u64,
}

/// What a service used in the last minute, on all servers that answered.
#[derive(Default)]
struct Sum {
    at: i64,
    cpu_milli: i64,
    memory_bytes: u64,
    net_in: u64,
    net_out: u64,
}

#[derive(Default)]
struct Last {
    containers: Option<Reading<HashMap<String, Counted>>>,
    server: Option<Reading<ServerUsage>>,
}

struct Reading<T> {
    at: i64,
    value: T,
}

type Found = (Result<Vec<ContainerUsage>>, Result<(ServerUsage, DiskSpace)>);

impl Meter {
    /// Measures everything once, and tells the teams whose servers and apps run out of something.
    /// Engine calls it every minute.
    pub async fn measure(&mut self, watch: &Watch<'_>) -> Result<()> {
        if !is_on(watch).await? {
            // `clear` would keep the memory.
            *self = Self::default();
            return limits::forget(watch).await;
        }
        let mut servers = servers::Entity::find().all(watch.db.read()).await?;
        servers.retain(answers);
        let saved = self.measure_all(watch, servers.clone()).await;
        saved.and(limits::check(watch, &servers, self).await)
    }

    /// What this version of the service used since then, the oldest first.
    pub(super) fn used(&self, service_id: &str, deploy_id: Option<&str>, since: i64) -> &[Used] {
        let part = (service_id.to_owned(), deploy_id.map(str::to_owned));
        let used = self.recent.get(&part).map_or(&[][..], Vec::as_slice);
        &used[used.partition_point(|used| used.at < since)..]
    }

    async fn measure_all(&mut self, watch: &Watch<'_>, servers: Vec<servers::Model>) -> Result<()> {
        self.last.retain(|id, _| servers.iter().any(|server| server.id == *id));
        let readings: Vec<_> = stream::iter(servers)
            .map(|server| async {
                let found = read(watch, &server.id).await;
                (server, watch.clock.now_ms(), found)
            })
            .buffer_unordered(SERVERS_AT_ONCE)
            .collect()
            .await;

        let live = Live::load(watch).await?;
        let mut samples = Vec::new();
        let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
        for (server, at, (containers, whole)) in readings {
            let last = self.last.entry(server.id.clone()).or_default();
            match containers {
                Ok(containers) => {
                    let (elapsed_ms, parts) = last.parts(at, containers);
                    for (part, used) in parts {
                        let cpu_milli = milli(used.cpu_total_ns, elapsed_ms);
                        let sum = sums.entry(part.0.clone()).or_default();
                        // The servers answer one after the other.
                        sum.at = sum.at.max(at);
                        sum.cpu_milli += cpu_milli;
                        sum.memory_bytes += used.memory_bytes;
                        sum.net_in += used.net_in;
                        sum.net_out += used.net_out;
                        if live.has(&part, &server.id) {
                            let memory_bytes = used.memory_bytes as i64;
                            let used = Used { at, cpu_milli, memory_bytes };
                            self.recent.entry(part).or_default().push(used);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!("the apps on {} could not be measured: {error}", server.name);
                }
            }
            match whole {
                Ok((usage, disk)) => samples.extend(last.server(at, server.id, usage, disk)),
                Err(error) => tracing::warn!("{} could not be measured: {error}", server.name),
            }
        }
        for (service_id, sum) in sums {
            let traffic = self.traffic.entry(service_id.clone()).or_default();
            traffic.at = sum.at;
            traffic.net_in += sum.net_in;
            traffic.net_out += sum.net_out;
            samples.push(of_service(service_id, &sum, traffic));
        }
        let oldest = watch.clock.now_ms() - limits::LONGEST_MS;
        // One that comes back later starts at 0 again, which counts as no traffic.
        self.traffic.retain(|_, traffic| traffic.at >= oldest);
        self.recent.retain(|_, used| {
            used.retain(|used| used.at >= oldest);
            // The answers of several servers come in any order.
            used.sort_by_key(|used| used.at);
            !used.is_empty()
        });
        save(watch, samples).await
    }
}

/// What runs where. A server only counts for its own apps.
struct Live {
    /// The server and the live deploy of each service.
    services: HashMap<String, (String, Option<String>)>,
    /// The services and the servers that run a copy of them.
    copies: HashSet<(String, String)>,
}

impl Live {
    async fn load(watch: &Watch<'_>) -> Result<Self> {
        let db = watch.db.read();
        // Not whole rows: the settings of a Compose project can be megabytes.
        let rows = services::Entity::find()
            .filter(services::Column::DeletedAt.is_null())
            .select_only()
            .columns([
                services::Column::Id,
                services::Column::ServerId,
                services::Column::LiveDeployId,
            ])
            .into_tuple::<(String, String, Option<String>)>();
        let rows = rows.all(db).await?.into_iter();
        let services = rows.map(|(id, server, live)| (id, (server, live))).collect();
        Ok(Self { services, copies: spread::all(db).await?.into_iter().collect() })
    }

    fn has(&self, (service_id, deploy_id): &Part, server_id: &str) -> bool {
        self.services.get(service_id).is_some_and(|(server, live)| {
            live == deploy_id
                && (server == server_id
                    || self.copies.contains(&(service_id.clone(), server_id.to_owned())))
        })
    }
}

fn of_service(service_id: String, sum: &Sum, traffic: &Traffic) -> usage_samples::ActiveModel {
    usage_samples::ActiveModel {
        id: Set(new_id("usg")),
        service_id: Set(Some(service_id)),
        server_id: Set(None),
        at: Set(sum.at),
        cpu_milli: Set(sum.cpu_milli),
        memory_bytes: Set(sum.memory_bytes as i64),
        disk_bytes: Set(0),
        net_in: Set(traffic.net_in as i64),
        net_out: Set(traffic.net_out as i64),
        cpu_total_milli: Set(None),
        memory_total_bytes: Set(None),
        disk_total_bytes: Set(None),
        swap_bytes: Set(None),
        swap_total_bytes: Set(None),
    }
}

impl Last {
    /// What each part used since the reading before, and how long that is. Its memory is what it
    /// uses now.
    fn parts(
        &mut self,
        at: i64,
        containers: Vec<ContainerUsage>,
    ) -> (i64, BTreeMap<Part, ContainerUsage>) {
        let counted = |usage: &ContainerUsage| Counted {
            cpu_ns: usage.cpu_total_ns,
            net_in: usage.net_in,
            net_out: usage.net_out,
        };
        let value = containers.iter().map(|usage| (usage.id.clone(), counted(usage))).collect();
        let mut parts: BTreeMap<Part, ContainerUsage> = BTreeMap::new();
        let Some(last) = self.containers.replace(Reading { at, value }) else {
            return (0, parts);
        };
        for mut usage in containers {
            let Some(service_id) = usage.labels.remove(SERVICE) else { continue };
            // One that was not there before was started since, so everything it used is new.
            let before = last.value.get(&usage.id).copied().unwrap_or_default();
            let sum = parts.entry((service_id, usage.labels.remove(DEPLOY))).or_default();
            sum.cpu_total_ns += grown(before.cpu_ns, usage.cpu_total_ns);
            sum.memory_bytes += usage.memory_bytes;
            sum.net_in += grown(before.net_in, usage.net_in);
            sum.net_out += grown(before.net_out, usage.net_out);
        }
        (at - last.at, parts)
    }

    fn server(
        &mut self,
        at: i64,
        server_id: String,
        usage: ServerUsage,
        disk: DiskSpace,
    ) -> Option<usage_samples::ActiveModel> {
        let last = self.server.replace(Reading { at, value: usage })?;
        let busy_ns = grown(last.value.cpu_busy_ns, usage.cpu_busy_ns);
        let idle_ns = grown(last.value.cpu_idle_ns, usage.cpu_idle_ns);
        Some(usage_samples::ActiveModel {
            id: Set(new_id("usg")),
            service_id: Set(None),
            server_id: Set(Some(server_id)),
            at: Set(at),
            cpu_milli: Set(milli(busy_ns, at - last.at)),
            memory_bytes: Set(usage.memory_used_bytes as i64),
            disk_bytes: Set(disk.total_bytes.saturating_sub(disk.free_bytes) as i64),
            net_in: Set(0),
            net_out: Set(0),
            cpu_total_milli: Set(Some(cores(busy_ns + idle_ns, at - last.at) * 1000)),
            memory_total_bytes: Set(Some(usage.memory_total_bytes as i64)),
            disk_total_bytes: Set(Some(disk.total_bytes as i64)),
            swap_bytes: Set(Some(usage.swap_used_bytes as i64)),
            swap_total_bytes: Set(Some(usage.swap_total_bytes as i64)),
        })
    }
}

/// A smaller number means that it was started again, and counts from 0.
fn grown(before: u64, now: u64) -> u64 {
    now.checked_sub(before).unwrap_or(now)
}

/// 1000 is one core that was busy all the time.
fn milli(cpu_ns: u64, elapsed_ms: i64) -> i64 {
    (cpu_ns / 1000) as i64 / elapsed_ms.max(1)
}

/// How many cores were busy or idle. The two clocks differ a little, so it is rounded.
fn cores(cpu_ns: u64, elapsed_ms: i64) -> i64 {
    ((milli(cpu_ns, elapsed_ms) + 500) / 1000).max(1)
}

async fn read(watch: &Watch<'_>, server_id: &str) -> Found {
    let host = match in_time(watch.hosts.host(server_id)).await {
        Ok(host) => host,
        Err(error) => return (Err(error), Err(anyhow!("it cannot be reached").into())),
    };
    let whole = async {
        let (usage, disk) = tokio::try_join!(host.server_usage(), host.disk())?;
        Ok((usage, disk))
    };
    tokio::join!(in_time(host.usage()), in_time(whole))
}

async fn in_time<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(TIMEOUT, work).await.unwrap_or_else(|_| Err(anyhow!("it takes too long").into()))
}

async fn save(watch: &Watch<'_>, samples: Vec<usage_samples::ActiveModel>) -> Result<()> {
    let db = watch.db.usage();
    for part in samples.chunks(ROWS_AT_ONCE) {
        usage_samples::Entity::insert_many(part.to_vec()).exec_without_returning(db).await?;
    }
    usage_samples::Entity::delete_many()
        .filter(usage_samples::Column::At.lt(watch.clock.now_ms() - KEEP.as_millis() as i64))
        .exec(db)
        .await?;
    Ok(())
}
