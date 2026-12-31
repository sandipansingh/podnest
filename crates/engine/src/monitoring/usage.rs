//! What apps and servers use: CPU, memory, network and disk, once a minute.
//!
//! Only while the setting `monitoring.enabled` is `true`.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use anyhow::anyhow;
use futures_util::{StreamExt, stream};
use podnest_core::{Result, new_id};
use podnest_db::{
    entities::{servers, usage_samples},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::time::timeout;

use super::{Watch, is_on, servers::answers};
use crate::{
    deploy::SERVICE,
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
}

#[derive(Default)]
struct Last {
    containers: Option<Reading<HashMap<String, u64>>>,
    server: Option<Reading<ServerUsage>>,
}

struct Reading<T> {
    at: i64,
    value: T,
}

type Found = (Result<Vec<ContainerUsage>>, Result<(ServerUsage, DiskSpace)>);

impl Meter {
    /// Measures everything once. Engine calls it every minute.
    pub async fn measure(&mut self, watch: &Watch<'_>) -> Result<()> {
        if !is_on(watch).await? {
            // `clear` would keep the memory.
            self.last = HashMap::new();
            return Ok(());
        }
        let mut servers = servers::Entity::find().all(watch.db.read()).await?;
        servers.retain(answers);
        self.last.retain(|id, _| servers.iter().any(|server| server.id == *id));
        let readings: Vec<_> = stream::iter(servers)
            .map(|server| async {
                let found = read(watch, &server.id).await;
                (server, watch.clock.now_ms(), found)
            })
            .buffer_unordered(SERVERS_AT_ONCE)
            .collect()
            .await;

        let mut samples = Vec::new();
        for (server, _, (containers, _)) in &readings {
            match containers {
                Ok(found) => eprintln!("PROBE {} {:?}", server.name, found.iter().map(|one| (&one.name, one.labels.get(SERVICE), one.memory_bytes)).collect::<Vec<_>>()),
                Err(error) => eprintln!("PROBE {} failed: {error:?}", server.name),
            }
        }
        for (server, at, (containers, whole)) in readings {
            let last = self.last.entry(server.id.clone()).or_default();
            match containers {
                Ok(containers) => samples.extend(last.services(at, containers)),
                Err(error) => {
                    tracing::warn!("the apps on {} could not be measured: {error}", server.name);
                }
            }
            match whole {
                Ok((usage, disk)) => samples.extend(last.server(at, server.id, usage, disk)),
                Err(error) => tracing::warn!("{} could not be measured: {error}", server.name),
            }
        }
        save(watch, samples).await
    }
}

impl Last {
    fn services(
        &mut self,
        at: i64,
        containers: Vec<ContainerUsage>,
    ) -> Vec<usage_samples::ActiveModel> {
        let cpu = containers.iter().map(|usage| (usage.id.clone(), usage.cpu_total_ns)).collect();
        let Some(last) = self.containers.replace(Reading { at, value: cpu }) else {
            return Vec::new();
        };
        let mut sums: BTreeMap<String, ContainerUsage> = BTreeMap::new();
        for mut usage in containers {
            let Some(service_id) = usage.labels.remove(SERVICE) else { continue };
            // One that was not there before was started since, so everything it used is new.
            let before = last.value.get(&usage.id).copied().unwrap_or_default();
            let sum = sums.entry(service_id).or_default();
            sum.cpu_total_ns += grown(before, usage.cpu_total_ns);
            sum.memory_bytes += usage.memory_bytes;
            sum.net_in += usage.net_in;
            sum.net_out += usage.net_out;
        }
        let sample = |(service_id, sum): (String, ContainerUsage)| usage_samples::ActiveModel {
            id: Set(new_id("usg")),
            service_id: Set(Some(service_id)),
            server_id: Set(None),
            at: Set(at),
            cpu_milli: Set(milli(sum.cpu_total_ns, at - last.at)),
            memory_bytes: Set(sum.memory_bytes as i64),
            disk_bytes: Set(0),
            net_in: Set(sum.net_in as i64),
            net_out: Set(sum.net_out as i64),
            cpu_total_milli: Set(None),
            memory_total_bytes: Set(None),
            disk_total_bytes: Set(None),
        };
        sums.into_iter().map(sample).collect()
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
