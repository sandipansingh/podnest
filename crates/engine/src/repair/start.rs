//! What happens once after engine started: builds wait until the live sites answer, and after a
//! restart of the server its owner gets one message.

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr},
    sync::Mutex,
    time::Duration,
};

use futures_util::{FutureExt, StreamExt, future::join_all, stream};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{notifications, services::Reach, tunnel},
    instance_team,
};
use podnest_core::{Clock, OrInternal, Result, SystemClock, new_id};
use podnest_db::{
    entities::{deploys, servers, services, settings},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::OnConflict},
    values::Json,
};
use podnest_integrations::notifications::Level;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    sync::OnceCell,
    time::{Instant, sleep, timeout, timeout_at},
};

use super::{away, tell};
use crate::{Engine, deploy, sites, sites::live, work::Every};

/// A site that is broken for good must not keep builds waiting, above all not the one with the fix.
const PATIENCE: Duration = Duration::from_secs(2 * 60);
/// Each question starts a tiny container, and a small server is busy enough now.
const AT_ONCE: usize = 4;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
const LOOK_AGAIN: Duration = Duration::from_secs(1);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const MOST_HOSTS: usize = 50;
const MOST_NAMES: usize = 10;
/// The queue stops a deploy that was interrupted so often.
const MOST_TRIES: i64 = 2;

/// Its row in `settings`, with a `Known`.
const SETTING: &str = "engine.last_start";
/// The switch of the question for the server's address. On when missing.
const MAY_ASK: &str = "address.look";

/// Asks a container for a page the way Caddy does. Every answer below 500 is fine. With a third
/// value, an open port that does not speak HTTP is fine too.
const ASK: &str = r#"
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
status=$(timeout 10 wget -S -O /dev/null "http://$ip:$1$2" 2>&1 |
  sed -n 's|^ *HTTP/[0-9.]* \([0-9][0-9]*\).*|\1|p' | head -n 1)
if [ -n "$status" ]; then
  [ "$status" -lt 500 ] && echo up
elif [ -n "$3" ]; then
  nc -z -w 5 "$ip" "$1" && echo up
fi
"#;

inventory::submit! {
    Every {
        name: "start",
        seconds: 60,
        run: |engine| Box::pin(async move {
            if engine.memory.start.is_done() {
                return Ok(());
            }
            // With certificates of its own, nobody outside knows this install by a name.
            let ask = !engine.config.tls_internal;
            let address = async { if ask { public_address().await } else { None } };
            after_start(&engine, &Machine::read().await?, address).await
        }),
    }
}

/// What this run of engine knows.
pub(super) struct Start {
    began: Instant,
    /// The servers whose sites answer.
    up: Mutex<HashSet<String>>,
    done: Mutex<bool>,
    /// Read before the first build of this engine, which would look the same.
    interrupted: OnceCell<Interrupted>,
}

impl Default for Start {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            up: Mutex::default(),
            done: Mutex::default(),
            interrupted: OnceCell::new(),
        }
    }
}

impl Start {
    fn is_done(&self) -> bool {
        *self.done.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_up(&self, server_id: &str) -> bool {
        self.began.elapsed() >= PATIENCE || self.up().contains(server_id)
    }

    fn up(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.up.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The server that Podnest runs on.
#[derive(Clone, Debug)]
pub struct Machine {
    /// New after each start of the server.
    pub boot_id: String,
    pub booted_at_ms: i64,
}

impl Machine {
    pub async fn read() -> Result<Self> {
        // Both are the server's own, also inside a container.
        let boot_id = tokio::fs::read_to_string("/proc/sys/kernel/random/boot_id").await?;
        let stat = tokio::fs::read_to_string("/proc/stat").await?;
        let booted = stat.lines().find_map(|line| line.strip_prefix("btime "));
        let booted = booted.and_then(|seconds| seconds.trim().parse::<i64>().ok());
        Ok(Self {
            boot_id: boot_id.trim().to_owned(),
            booted_at_ms: booted.map_or_else(|| SystemClock.now_ms(), |seconds| seconds * 1000),
        })
    }
}

/// A server often knows only an inner address, so it asks from outside, like the installer.
async fn public_address() -> Option<Ipv4Addr> {
    let ask = async || {
        let client = reqwest::Client::builder()
            .no_proxy()
            .local_address(IpAddr::from(Ipv4Addr::UNSPECIFIED))
            .timeout(LOOKUP_TIMEOUT)
            .build()?;
        let answer = client.get("https://one.one.one.one/cdn-cgi/trace").send().await?;
        answer.error_for_status()?.text().await
    };
    // The network may need a moment after a boot.
    for wait in [1, 5, 0] {
        match ask().await {
            Ok(text) => return address_in(&text),
            Err(error) => tracing::debug!("the server's address is not known: {error}"),
        }
        sleep(Duration::from_secs(wait)).await;
    }
    None
}

fn address_in(trace: &str) -> Option<Ipv4Addr> {
    trace.lines().find_map(|line| line.strip_prefix("ip="))?.trim().parse().ok()
}

/// What the last start of engine saw.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    boot_id: String,
    address: Option<Ipv4Addr>,
    /// The start of the server after which the address was last found out. An older Podnest did not
    /// save it.
    #[serde(default)]
    asked_in: Option<String>,
}

/// Whether a build may take the server's memory now. After a restart, live sites come first.
pub async fn may_build(engine: &Engine, server_id: &str) -> Result<bool> {
    let start = &engine.memory.start;
    start.interrupted.get_or_try_init(|| interrupted(engine).boxed()).await?;
    if start.is_up(server_id) {
        return Ok(true);
    }
    if !live(engine, server_id).await?.is_empty() {
        return Ok(false);
    }
    start.up().insert(server_id.to_owned());
    Ok(true)
}

/// Waits for the live sites, then tells the owner about a restart of the server, and about names
/// that lead to its old address. `address` finds the server's address on the internet, if it can.
/// It asks somebody outside, so it runs only once after each start of the server, and never when
/// that is switched off. The first engine asks too, or the first restart had nothing to compare.
pub async fn after_start(
    engine: &Engine,
    machine: &Machine,
    address: impl Future<Output = Option<Ipv4Addr>>,
) -> Result<()> {
    let start = &engine.memory.start;
    let interrupted = start.interrupted.get_or_try_init(|| interrupted(engine).boxed()).await?;
    let last: Option<Known> =
        setting(engine, SETTING).await?.and_then(|value| serde_json::from_value(value).ok());
    let asked_in = last.as_ref().and_then(|last| last.asked_in.clone());
    let ask = asked_in.as_ref() != Some(&machine.boot_id)
        && setting(engine, MAY_ASK).await? != Some(json!(false));
    let address = async { if ask { address.await } else { None } };
    let servers = servers::Entity::find().all(engine.cx.db.read()).await?;
    // The team hears about a lost server from its own alert.
    let there = servers.iter().filter(|server| !away(server));
    let sites = join_all(there.map(|server| wait_for_sites(engine, &server.id)));
    // Without internet the address takes a while, and builds must not wait for it.
    let (waited, address) = tokio::join!(sites, address);
    let mut came = Came::default();
    for sites in waited {
        let sites = sites?;
        came.up += sites.up;
        came.down.extend(sites.down);
    }

    let known = Known {
        boot_id: machine.boot_id.clone(),
        address: address.or(last.as_ref().and_then(|last| last.address)),
        // Without an answer, the next engine asks again.
        asked_in: address.map(|_| machine.boot_id.clone()).or(asked_in),
    };
    let mut notices = Vec::new();
    if let Some(last) = &last {
        if last.boot_id != known.boot_id {
            notices.push(came.notice(engine, interrupted, machine.booted_at_ms));
        }
        if let (Some(old), Some(new)) = (last.address, known.address)
            && old != new
        {
            notices.extend(moved(engine, old, new).await?);
        }
    }
    if last.as_ref() != Some(&known) {
        // Saved together with the messages, so that a crash here neither loses nor repeats them.
        let tx = engine.cx.db.begin_write().await?;
        let row = settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(SETTING.to_owned()),
            value: Set(Some(Json(json!(known)))),
            value_sealed: Set(None),
        };
        let change = OnConflict::column(settings::Column::Key)
            .update_column(settings::Column::Value)
            .to_owned();
        settings::Entity::insert(row).on_conflict(change).exec_without_returning(&*tx).await?;
        if !notices.is_empty() {
            let team_id = instance_team(&*tx).await?;
            for notice in &notices {
                notifications::send(&tx, &*engine.cx.clock, &team_id, notice).await?;
            }
        }
        tx.commit().await?;
    }
    *start.done.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
    Ok(())
}

async fn setting(engine: &Engine, key: &str) -> Result<Option<serde_json::Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key));
    Ok(row.one(engine.cx.db.read()).await?.and_then(|row| row.value).map(|value| value.0))
}

/// The apps whose deploy was cut off by the end of the last engine.
#[derive(Debug, Default)]
struct Interrupted {
    /// The queue runs these again.
    again: Vec<String>,
    /// It was not the first time, so the queue gives them up.
    stopped: Vec<String>,
}

async fn interrupted(engine: &Engine) -> Result<Interrupted> {
    let db = engine.cx.db.read();
    let open = deploys::Entity::find()
        .filter(deploys::Column::State.is_in(podnest_actions::areas::deploys::RUNNING))
        .filter(deploys::Column::Tries.gt(0))
        .all(db)
        .await?;
    let ids: Vec<&str> = open.iter().map(|row| &*row.service_id).collect();
    let services = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let mut found = Interrupted::default();
    for service in services {
        let again = |row: &deploys::Model| row.service_id == service.id && row.tries < MOST_TRIES;
        let list = if open.iter().any(again) { &mut found.again } else { &mut found.stopped };
        list.push(service.name);
    }
    Ok(found)
}

#[derive(Default)]
struct Came {
    up: usize,
    down: Vec<String>,
}

impl Came {
    fn notice(
        &self,
        engine: &Engine,
        interrupted: &Interrupted,
        booted_at_ms: i64,
    ) -> podnest_integrations::notifications::Notice {
        let all = self.up + self.down.len();
        let mut text = match (all, self.down.is_empty()) {
            (0, _) => "Podnest is back.".to_owned(),
            (1, true) => "Podnest and its site are back.".to_owned(),
            (_, true) => format!("Podnest and all {all} sites are back."),
            _ => format!(
                "Podnest is back, and {} of {all} sites. These do not answer yet: {}.",
                self.up,
                names(&self.down)
            ),
        };
        if !interrupted.again.is_empty() {
            let names = names(&interrupted.again);
            text.push_str(&format!("\nInterrupted deploys, which run again: {names}."));
        }
        if !interrupted.stopped.is_empty() {
            let names = names(&interrupted.stopped);
            text.push_str(&format!("\nStopped, because it was interrupted twice: {names}."));
        }
        let level = if self.down.is_empty() { Level::Info } else { Level::Warning };
        let title = "The server restarted".to_owned();
        let mut notice = tell::notice(engine, "server.restarted", level, title, text);
        // When it happened, not when the sites were back.
        notice.at_ms = booted_at_ms;
        notice
    }
}

fn names(names: &[String]) -> String {
    let mut text = names[..names.len().min(MOST_NAMES)].join(", ");
    if names.len() > MOST_NAMES {
        text.push_str(&format!(" and {} more", names.len() - MOST_NAMES));
    }
    text
}

/// Waits until each live site of a server answered once, or `PATIENCE` is over.
async fn wait_for_sites(engine: &Engine, server_id: &str) -> Result<Came> {
    let mut waiting = live(engine, server_id).await?;
    let all = waiting.len();
    let start = &engine.memory.start;
    loop {
        // One that begins late still asks each site for a moment.
        let end = (start.began + PATIENCE).max(Instant::now() + ANSWER_TIMEOUT);
        let ask = async |(_, row): (_, deploys::Model)| answers(engine, server_id, &row).await;
        waiting = without_answer(waiting, end, ask).await;
        if waiting.is_empty() || start.began.elapsed() >= PATIENCE {
            break;
        }
        sleep(LOOK_AGAIN).await;
    }
    start.up().insert(server_id.to_owned());
    let mut down: Vec<String> = waiting.into_iter().map(|(service, _)| service.name).collect();
    down.sort();
    Ok(Came { up: all - down.len(), down })
}

/// Asks every site once, a few at a time, and gives back those without an answer. After `end`
/// nobody is asked any more, however long the others took.
async fn without_answer<T: Clone, F: Future<Output = bool>>(
    sites: Vec<T>,
    end: Instant,
    ask: impl Fn(T) -> F,
) -> Vec<T> {
    let ask = &ask;
    stream::iter(sites)
        .map(async |site| {
            let end = end.min(Instant::now() + ANSWER_TIMEOUT);
            let answer = timeout_at(end, ask(site.clone())).await;
            (!answer.unwrap_or(false)).then_some(site)
        })
        .buffer_unordered(AT_ONCE)
        .filter_map(async |site| site)
        .collect()
        .await
}

/// How often it crashed before does not matter: many apps do until their database is there.
async fn answers(engine: &Engine, server_id: &str, row: &deploys::Model) -> bool {
    let ask = async {
        if podnest_actions::areas::services::only_jobs(&row.settings.0) {
            return Ok(true);
        }
        let host = engine.host(server_id).await?;
        let state = host.state(&row.id).await?;
        if !state.is_some_and(|state| state.running && !state.restarting) {
            return Ok(false);
        }
        let settings = podnest_actions::areas::services::AppSettings::read(&row.settings.0)?;
        if settings.reach == Reach::Nobody {
            return Ok(true);
        }
        let port = deploy::port(row).to_string();
        if settings.grpc {
            let command = ["sh", "-c", deploy::check::GRPC_SCRIPT, "sh", &port, "0"];
            let said = host.run_beside(&row.id, &command.map(str::to_owned)).await?;
            return Ok(said.out.starts_with(b"status 200"));
        }
        let open = if settings.reach == Reach::Private { "open" } else { "" };
        let command =
            ["sh", "-c", ASK, "sh", &port, &settings.health_path, open].map(str::to_owned);
        Ok::<_, podnest_core::Error>(
            deploy::check::ask_beside(&*host, &row.id, settings.https_inside, &command).await?.out
                == b"up\n",
        )
    };
    ask.await.unwrap_or_else(|error| {
        tracing::debug!("{} does not answer yet: {error}", row.id);
        false
    })
}

/// Which names do not lead to the server any more since its address changed.
async fn moved(
    engine: &Engine,
    old: Ipv4Addr,
    new: Ipv4Addr,
) -> Result<Option<podnest_integrations::notifications::Notice>> {
    // Then the names lead to Cloudflare, which knows the server by its tunnel.
    if tunnel::wanted(&engine.cx).await?.is_some() {
        return Ok(None);
    }
    let sites = sites::of(engine, LOCAL_SERVER).await?;
    let hosts = sites.into_iter().map(|site| site.host.replace('*', "podnest"));
    let found: HashMap<String, bool> = stream::iter(hosts.take(MOST_HOSTS))
        .map(async |host| {
            let found = timeout(LOOKUP_TIMEOUT, tokio::net::lookup_host((&*host, 443))).await;
            // A name that cannot be found now says nothing about the address.
            let found = found.internal().ok()?.ok()?;
            let all: Vec<IpAddr> =
                found.map(|address| address.ip()).filter(IpAddr::is_ipv4).collect();
            (!all.is_empty()).then(|| (host, all.contains(&IpAddr::V4(new))))
        })
        .buffer_unordered(AT_ONCE)
        .filter_map(async |found| found)
        .collect()
        .await;
    let mut wrong: Vec<String> =
        found.into_iter().filter_map(|(host, right)| (!right).then_some(host)).collect();
    if wrong.is_empty() {
        return Ok(None);
    }
    wrong.sort();
    let title = format!("The server's address changed to {new}");
    let text = format!(
        "It was {old} before. These names do not lead to the new address: {}. Change their DNS \
         records to {new}. If a proxy such as Cloudflare stands in front, change the address there.",
        names(&wrong)
    );
    Ok(Some(tell::notice(engine, "server.address_changed", Level::Warning, title, text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address_in_the_answer() {
        assert_eq!(address_in("fl=1\nip=203.0.113.7\nts=1\n"), Some([203, 0, 113, 7].into()));
        assert_eq!(address_in("fl=1\nip=2001:db8::1\n"), None);
        assert_eq!(address_in(""), None);
    }

    #[test]
    fn what_an_older_podnest_saved_still_counts() {
        let old = json!({ "boot_id": "first", "address": "203.0.113.7" });
        let known: Known = serde_json::from_value(old).unwrap();
        assert_eq!(known.address, Some([203, 0, 113, 7].into()));
        assert_eq!(known.asked_in, None);
    }

    #[test]
    fn a_long_list_is_cut() {
        let many: Vec<String> = (0..12).map(|n| n.to_string()).collect();
        assert_eq!(names(&many), "0, 1, 2, 3, 4, 5, 6, 7, 8, 9 and 2 more");
        assert_eq!(names(&many[..2]), "0, 1");
    }

    #[tokio::test(start_paused = true)]
    async fn a_broken_site_does_not_hold_up_builds_forever() {
        let start = Start::default();
        assert!(!start.is_up("srv_1"));
        tokio::time::advance(PATIENCE).await;
        assert!(start.is_up("srv_1"));
    }

    #[tokio::test(start_paused = true)]
    async fn many_hanging_sites_do_not_take_longer_than_the_patience() {
        let start = Instant::now();
        let sites: Vec<u8> = (0..60).collect();
        let hang = async |_: u8| std::future::pending().await;
        assert_eq!(without_answer(sites, start + PATIENCE, hang).await.len(), 60);
        assert_eq!(start.elapsed(), PATIENCE);
    }
}
