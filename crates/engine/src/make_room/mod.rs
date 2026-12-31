//! Keeps the disks of the servers free. Two things call this: a deploy, after which only so many
//! earlier versions stay, and a check every few minutes that makes room where a disk fills up.
//!
//! Only three things ever go, and nothing here lists or prunes anything else: BuildKit's cache in
//! Podnest's own builder, images that Podnest named after a deploy that nobody needs, and earlier
//! versions that `podnest_actions::areas::make_room::spare` gives free.

mod message;
mod versions;

use std::time::Duration;

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        make_room::{self as area, HANDLER, LastCleaning, TRIM},
        servers::{OFFLINE, WAITING},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{entities::servers, queue::JobKind, sea_orm::EntityTrait};
use tokio::time::timeout;

pub(crate) use self::versions::keep;
use self::versions::{Gone, give_up};
pub use self::versions::{leftovers, trim};
use crate::{
    Engine, build_servers,
    host::{DiskSpace, Host},
    monitoring::used_percent,
    work::{Every, Handler},
};

/// It ends this far below the limit, or it would start again after the next deploy.
const BELOW: u64 = 5;
/// And with this much free. Builds stop below 2 GB, and the next one needs some of it.
const FREE_BYTES: u64 = 3 * 1024 * 1024 * 1024;
/// If a disk stays full of data, the build cache does not go again before this.
const AGAIN_MS: i64 = 24 * 60 * 60 * 1000;
/// Unless the disk fills up further.
const SOONER_MS: i64 = 15 * 60 * 1000;
const FULLER: u64 = 3;
/// A server that needs longer for one answer is left alone.
const ANSWER: Duration = Duration::from_secs(20);
/// Of one cleaning.
const LONGEST: Duration = Duration::from_secs(30 * 60);

inventory::submit! {
    Every { name: "make_room", seconds: 5 * 60, run: |engine| Box::pin(async move {
        order_due(&engine).await
    }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: HANDLER,
        run: |engine, job, stop| Box::pin(async move {
            let by_person = job.payload["by_person"] == true;
            tokio::select! {
                () = stop.cancelled() => Err(Error::conflict("It was stopped.")),
                result = make_room(&engine, &job.server_id, by_person) => result.map(drop),
            }
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: TRIM,
        run: |engine, job, _| Box::pin(async move {
            trim(&engine, job.payload["service_id"].as_str()).await
        }),
    }
}

/// Orders a cleaning of every server whose disk is too full.
#[doc(hidden)]
pub async fn order_due(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let rules = area::rules(db).await?;
    if !rules.automatic {
        return Ok(());
    }
    let last = area::all_last(db).await?;
    let rows = servers::Entity::find().all(db).await?;
    for id in last.keys().filter(|id| rows.iter().all(|row| row.id != **id)) {
        let tx = engine.cx.db.begin_write().await?;
        area::forget_server(&tx, id).await?;
        tx.commit().await?;
    }
    for server in rows.iter().filter(|row| ![OFFLINE, WAITING].contains(&&*row.status)) {
        let ask = async { engine.host(&server.id).await?.disk().await };
        let disk = match timeout(ANSWER, ask).await {
            Ok(Ok(disk)) => disk,
            // `monitoring` says so too, each minute.
            Ok(Err(_)) | Err(_) => continue,
        };
        let now = engine.cx.clock.now_ms();
        if !is_full(&disk, rules.percent) || !is_due(last.get(&server.id), &disk, now) {
            continue;
        }
        let tx = engine.cx.db.begin_write().await?;
        if !area::is_busy(&*tx, &server.id).await? {
            area::order(&tx, &server.id, false, now).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

fn is_full(disk: &DiskSpace, percent: u8) -> bool {
    used_percent(disk) >= percent.into() || disk.is_full()
}

fn has_room(disk: &DiskSpace, percent: u8) -> bool {
    used_percent(disk) <= u64::from(percent).saturating_sub(BELOW) && disk.free_bytes >= FREE_BYTES
}

fn is_due(last: Option<&LastCleaning>, disk: &DiskSpace, now_ms: i64) -> bool {
    let Some(last) = last else { return true };
    let since = now_ms - last.at;
    let fuller =
        last.used_percent.is_none_or(|before| used_percent(disk) >= u64::from(before) + FULLER);
    since >= AGAIN_MS || (since >= SOONER_MS && (fuller || disk.is_full()))
}

/// Makes room on one server: first what costs nobody anything, then the oldest versions of the apps
/// there until the disk has room. By itself it only gives up versions that can be built again.
///
/// What went wrong is saved for the dashboard, and does not keep the rest.
#[doc(hidden)]
pub async fn make_room(engine: &Engine, server_id: &str, by_person: bool) -> Result<LastCleaning> {
    let cx = &engine.cx;
    let rules = area::rules(cx.db.read()).await?;
    let host = engine.host(server_id).await?;
    let before = host.disk().await?;
    if !by_person && (!rules.automatic || !is_full(&before, rules.percent)) {
        // Somebody switched it off or made room since it was ordered.
        return Ok(LastCleaning::default());
    }
    let mut work = Work {
        engine,
        host: &*host,
        server_id,
        percent: rules.percent,
        by_person,
        gone: Vec::new(),
        problem: None,
    };
    if timeout(LONGEST, work.all()).await.is_err() {
        work.problem.get_or_insert("There was not enough time for everything.".to_owned());
    }
    let Work { gone, problem, .. } = work;
    let after = host.disk().await.ok();
    let last = LastCleaning {
        at: cx.clock.now_ms(),
        freed_bytes: after.map_or(0, |after| after.free_bytes.saturating_sub(before.free_bytes)),
        versions: gone.len().try_into().unwrap_or(u32::MAX),
        used_percent: after.map(|after| used_percent(&after).try_into().unwrap_or(100)),
        problem,
    };
    let tx = cx.db.begin_write().await?;
    area::save_last(&tx, server_id, &last).await?;
    message::tell(engine, &tx, server_id, &last, &gone).await?;
    tx.commit().await?;
    Ok(last)
}

struct Work<'a> {
    engine: &'a Engine,
    host: &'a dyn Host,
    server_id: &'a str,
    percent: u8,
    by_person: bool,
    gone: Vec<Gone>,
    /// The first one.
    problem: Option<String>,
}

impl Work<'_> {
    async fn all(&mut self) {
        let left = leftovers(self.engine, self.server_id).await;
        self.note("old images", left);
        if !self.by_person && self.is_enough().await {
            return;
        }
        let cache = clear_cache(self.engine, self.server_id).await;
        self.note("the build cache", cache);
        // Versions are worth more than a cache, so they only go if the disk is still too full.
        match self.host.disk().await {
            Ok(disk) if is_full(&disk, self.percent) => {}
            Ok(_) => return,
            Err(error) => return self.note("the rest", Err(error)),
        }
        let versions = self.versions().await;
        self.note("earlier versions", versions);
    }

    fn note(&mut self, what: &str, result: Result<()>) {
        if let Err(error) = result {
            tracing::warn!("{what} on {} stay for now: {error}", self.server_id);
            self.problem.get_or_insert(error.public_message());
        }
    }

    /// Whether to stop here. Also if the disk cannot be read: then nothing more is deleted.
    async fn is_enough(&mut self) -> bool {
        match self.host.disk().await {
            Ok(disk) => has_room(&disk, self.percent),
            Err(error) => {
                self.note("the rest", Err(error));
                true
            }
        }
    }

    /// Every app gives up its oldest version before any app gives up a second one of its last ones:
    /// those that have the most come first.
    async fn versions(&mut self) -> Result<()> {
        let services = versions::with_earlier(self.engine, self.server_id).await?;
        let longest = services.iter().map(|(_, count)| *count).max().unwrap_or_default();
        for most in (1..longest).rev() {
            for (id, _) in services.iter().filter(|(_, count)| *count > most) {
                match give_up(self.engine, id, most, self.by_person).await {
                    Ok(gone) if gone.is_empty() => continue,
                    Ok(gone) => self.gone.extend(gone),
                    Err(error) => {
                        tracing::warn!("versions of {id} stay for now: {error}");
                        self.problem.get_or_insert(error.public_message());
                        continue;
                    }
                }
                if self.host.disk().await.is_ok_and(|disk| has_room(&disk, self.percent)) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

async fn clear_cache(engine: &Engine, server_id: &str) -> Result<()> {
    if server_id == LOCAL_SERVER {
        return engine.builder.clear_cache().await;
    }
    build_servers::clear_cache(engine, server_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn disk(total: u64, free: u64) -> DiskSpace {
        DiskSpace { total_bytes: total * GB, free_bytes: free * GB }
    }

    #[test]
    fn it_starts_at_the_limit_and_ends_a_little_below() {
        assert!(!is_full(&disk(100, 16), 85));
        assert!(is_full(&disk(100, 15), 85));
        assert!(!has_room(&disk(100, 19), 85));
        assert!(!has_room(&disk(10, 2), 85) && has_room(&disk(10, 3), 85));
        assert!(has_room(&disk(100, 20), 85));
        // Builds stop on such a small disk before it is 85% full.
        assert!(is_full(&disk(10, 1), 95) && !has_room(&disk(10, 1), 95));
    }

    #[test]
    fn a_disk_full_of_data_does_not_lose_the_build_cache_all_the_time() {
        const HOUR: i64 = 60 * 60 * 1000;
        let last = LastCleaning { at: 0, used_percent: Some(88), ..Default::default() };
        let due = |free, hours| is_due(Some(&last), &disk(100, free), hours * HOUR);
        assert!(is_due(None, &disk(100, 12), 0));
        assert!(!due(12, 1) && !due(12, 23));
        assert!(due(12, 24));
        // It fills up further.
        assert!(!due(9, 0) && due(9, 1));
        assert!(!due(1, 0) && due(1, 1));
    }
}
