//! Keeps the disks of the servers free. Two things call this: a deploy, after which only so many
//! earlier versions stay, and a check every few minutes that makes room where a disk fills up.
//!
//! Only three things ever go, and nothing here lists or prunes anything else: BuildKit's cache in
//! Podnest's own builder, images that Podnest named after a deploy that nobody needs, and earlier
//! versions that `podnest_actions::areas::make_room::spare` gives free.

mod message;
mod versions;

use std::time::Duration;

use futures_util::{StreamExt, stream};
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
    host::DiskSpace,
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
const SERVERS_AT_ONCE: usize = 20;
/// If all apps gave up a version and this did not come free, versions may not be what fills the disk.
const WORTH_BYTES: u64 = 50 * 1024 * 1024;
/// So many times in a row. Once proves little: the next version, or an image that somebody made from
/// this one, can still hold the same files.
const USELESS_ROUNDS: usize = 2;
/// Of a message from a server, which can be of another team.
const LONGEST_PROBLEM: usize = 300;
const NOT_THE_VERSIONS: &str = "Old versions are not what fills this disk, so the others stay. Look at \
                                the volumes, or at files outside of Podnest.";
const NOTHING_LEFT: &str = "The disk is still too full, and nothing is left that Podnest may delete now by \
                            itself. Look at the volumes, or at files outside of Podnest.";
/// Of one cleaning.
const LONGEST: Duration = Duration::from_secs(30 * 60);

inventory::submit! {
    Every { name: "make_room", seconds: 5 * 60, run: |engine| Box::pin(async move {
        order_due(&engine).await
    }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Cron,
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
        kind: JobKind::Cron,
        name: TRIM,
        run: |engine, job, stop| Box::pin(async move {
            tokio::select! {
                () = stop.cancelled() => Err(Error::conflict("It was stopped.")),
                result = trim(&engine, job.payload["service_id"].as_str()) => result,
            }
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
    // Side by side, so that slow servers do not hold up the others.
    let mut asked = Vec::new();
    for server in &rows {
        if ![OFFLINE, WAITING].contains(&&*server.status) {
            asked.push(needs_room(engine, &server.id, rules.percent, last.get(&server.id)));
        }
    }
    let mut full = stream::iter(asked).buffer_unordered(SERVERS_AT_ONCE);
    while let Some(id) = full.next().await {
        let Some(id) = id else { continue };
        let tx = engine.cx.db.begin_write().await?;
        if !area::is_busy(&*tx, &id).await? {
            area::order(&tx, &id, false, engine.cx.clock.now_ms()).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// The server's ID if its disk is too full and it is time to clean it.
async fn needs_room(
    engine: &Engine,
    server_id: &str,
    percent: u8,
    last: Option<&LastCleaning>,
) -> Option<String> {
    // `monitoring` tells people about a server that does not answer.
    let disk = disk_of(engine, server_id).await.ok()?;
    let due = is_full(&disk, percent) && is_due(last, &disk, engine.cx.clock.now_ms());
    due.then(|| server_id.to_owned())
}

async fn disk_of(engine: &Engine, server_id: &str) -> Result<DiskSpace> {
    let ask = async { engine.host(server_id).await?.image_disk().await };
    let late = |_| Error::conflict("The server takes too long to say how full its disk is.");
    timeout(ANSWER, ask).await.map_err(late)?
}

fn is_full(disk: &DiskSpace, percent: u8) -> bool {
    used_percent(disk) >= percent.into() || disk.is_full()
}

fn has_room(disk: &DiskSpace, percent: u8) -> bool {
    used_percent(disk) <= u64::from(percent).saturating_sub(BELOW) && disk.free_bytes >= FREE_BYTES
}

/// A disk that cannot be read counts as enough, so that nothing goes without need.
fn is_enough(disk: &Result<DiskSpace>, percent: u8) -> bool {
    disk.as_ref().map_or(true, |disk| has_room(disk, percent))
}

fn is_due(last: Option<&LastCleaning>, disk: &DiskSpace, now_ms: i64) -> bool {
    let Some(last) = last else { return true };
    let since = now_ms - last.at;
    let fuller =
        last.used_percent.is_none_or(|before| used_percent(disk) >= u64::from(before) + FULLER);
    let helped = last.freed_bytes >= WORTH_BYTES;
    since >= AGAIN_MS || (since >= SOONER_MS && (fuller || (disk.is_full() && helped)))
}

/// Makes room on one server: first what costs nobody anything, then the oldest versions of the apps
/// there until the disk has room. By itself it only gives up versions that can be built again.
///
/// What went wrong is saved for the dashboard, and does not keep the rest.
#[doc(hidden)]
pub async fn make_room(engine: &Engine, server_id: &str, by_person: bool) -> Result<LastCleaning> {
    let cx = &engine.cx;
    let rules = area::rules(cx.db.read()).await?;
    let before = disk_of(engine, server_id).await?;
    if !by_person && (!rules.automatic || !is_full(&before, rules.percent)) {
        // Somebody switched it off or made room since it was ordered.
        return Ok(LastCleaning::default());
    }
    let mut work = Work {
        engine,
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
    let after = disk_of(engine, server_id).await.ok();
    let last = LastCleaning {
        at: cx.clock.now_ms(),
        freed_bytes: after.map_or(0, |after| {
            after.free_bytes.min(after.total_bytes).saturating_sub(before.free_bytes)
        }),
        versions: gone.len().try_into().unwrap_or(u32::MAX),
        used_percent: after.map(|after| used_percent(&after).try_into().unwrap_or(100)),
        problem: problem.map(|text| text.chars().take(LONGEST_PROBLEM).collect()),
    };
    let tx = cx.db.begin_write().await?;
    area::save_last(&tx, server_id, &last).await?;
    message::tell(engine, &tx, server_id, &last, &gone).await?;
    tx.commit().await?;
    Ok(last)
}

struct Work<'a> {
    engine: &'a Engine,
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
        match disk_of(self.engine, self.server_id).await {
            Ok(disk) if is_full(&disk, self.percent) => {}
            Ok(_) => return,
            Err(error) => return self.note("the rest", Err(error)),
        }
        let versions = self.versions().await;
        self.note("earlier versions", versions);
        if disk_of(self.engine, self.server_id).await.is_ok_and(|disk| is_full(&disk, self.percent))
        {
            self.problem.get_or_insert(NOTHING_LEFT.to_owned());
        }
    }

    fn note(&mut self, what: &str, result: Result<()>) {
        if let Err(error) = result {
            tracing::warn!("{what} on {} stay for now: {error}", self.server_id);
            self.problem.get_or_insert(error.public_message());
        }
    }

    /// Whether to stop here. Also if the disk cannot be read: then nothing more is deleted.
    async fn is_enough(&mut self) -> bool {
        let disk = disk_of(self.engine, self.server_id).await;
        let enough = is_enough(&disk, self.percent);
        self.note("the rest", disk.map(drop));
        enough
    }

    /// Every app gives up its oldest version before any app gives up a second one of its last ones:
    /// those that have the most come first.
    async fn versions(&mut self) -> Result<()> {
        let services = versions::with_earlier(self.engine, self.server_id).await?;
        let longest = services.iter().map(|(_, count)| *count).max().unwrap_or_default();
        let mut useless = 0;
        for most in (1..longest).rev() {
            let before = disk_of(self.engine, self.server_id).await?.free_bytes;
            let count = self.gone.len();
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
                if self.is_enough().await {
                    return Ok(());
                }
            }
            let freed =
                disk_of(self.engine, self.server_id).await?.free_bytes.saturating_sub(before);
            if self.gone.len() == count {
                continue;
            }
            useless = if freed < WORTH_BYTES { useless + 1 } else { 0 };
            if useless == USELESS_ROUNDS {
                self.problem.get_or_insert(NOT_THE_VERSIONS.to_owned());
                return Ok(());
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
    fn nothing_more_goes_if_the_disk_cannot_be_read() {
        assert!(is_enough(&Err(Error::conflict("no answer")), 85));
        assert!(is_enough(&Ok(disk(100, 20)), 85) && !is_enough(&Ok(disk(100, 12)), 85));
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
