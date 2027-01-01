//! Copies what services write to their logs to the places a person chose, such as Loki.
//!
//! Docker keeps the last 30 MB of each log on the disk, and that is the only buffer. A target that
//! is down is simply read for later, from where it stopped. So nothing piles up in memory, and an
//! app never waits for a target.
//!
//! Every container and target has a task of its own, so one that is slow holds up no other. Lines
//! can arrive twice after a crash or a lost answer. They are lost only if Docker has already
//! deleted them, or if a target has not taken them for [`Pace::give_up`].
//!
//! The values of secret env vars and a database's password are taken out first. If they cannot be
//! read, nothing is sent. What this cannot find is in `docs/design.md`, under "Secrets".
//!
//! While no service has a target, only one small question to the database is left.

pub(crate) mod follow;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use futures_util::future::join_all;
use podnest_actions::{
    Cx,
    areas::{connections, log_export as targets, services::Found},
};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    entities::{connections as rows, settings},
    kinds::ConnectionKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    values::{Json, Sealed},
};
use podnest_integrations::log_sinks::LogSink;
use serde_json::json;
use tokio::{
    sync::Semaphore,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

use self::follow::{End, Follow, Position, Sink};
use crate::{
    commands,
    deploy::SERVICE,
    host::{ContainerState, Host},
    monitoring::Hosts,
    work::Every,
};

inventory::submit! {
    Every {
        name: "log_export",
        seconds: Pace::NORMAL.look.as_secs(),
        run: |engine| Box::pin(async move {
            run(&engine.cx, &engine.servers, Pace::NORMAL).await
        }),
    }
}

/// What a connection's `status` says once lines were sent to it.
const OK: &str = "ok";
const FAILING: &str = "failing";

/// The row in `settings` that says how far each log was sent, for the next start of engine.
const POSITIONS: &str = "log_export_positions";

/// One server that does not answer must not hold up the others.
const LONGEST_LIST: Duration = Duration::from_secs(10);

/// How often and how long. Tests are faster.
#[derive(Clone, Copy)]
pub struct Pace {
    /// Between two looks for new containers and changed settings.
    pub look: Duration,
    /// How long lines are collected before they are sent together.
    pub gather: Duration,
    /// Targets that never answer must not hold the room of the others for long.
    pub longest_send: Duration,
    /// After the first failure. It doubles each time, up to `longest_wait`.
    pub first_wait: Duration,
    pub longest_wait: Duration,
    /// Lines that a target has not taken for so long are left out. It may never take them, for
    /// example because they are too old for it, and all later ones would wait behind them.
    pub give_up: Duration,
    /// Between two times that the positions are saved.
    pub save: Duration,
}

impl Pace {
    pub const NORMAL: Self = Self {
        look: Duration::from_secs(5),
        gather: Duration::from_secs(1),
        longest_send: Duration::from_secs(15),
        first_wait: Duration::from_secs(2),
        longest_wait: Duration::from_secs(60),
        // So a target may be away for an hour without losing anything.
        give_up: Duration::from_secs(60 * 60),
        save: Duration::from_secs(10),
    };
}

/// Sends logs for as long as a service has a target. If none has, it ends at once.
pub async fn run(cx: &Cx, hosts: &dyn Hosts, pace: Pace) -> Result<()> {
    if targets::all(cx.db.read()).await?.is_empty() {
        return Ok(());
    }
    let positions = load(cx).await?;
    let mut export = Export {
        cx,
        hosts,
        pace,
        copies: HashMap::new(),
        sinks: HashMap::new(),
        saved: positions.clone(),
        positions,
        room: Arc::new(Semaphore::new(follow::ALL_AT_ONCE)),
        failing_room: Arc::new(Semaphore::new(follow::FAILING_AT_ONCE)),
        saved_at: Instant::now(),
    };
    loop {
        match export.look().await {
            Ok(true) => {}
            Ok(false) => return forget(cx).await,
            // The database may be busy or away. What runs goes on.
            Err(error) => tracing::error!("could not look for logs to send: {error}"),
        }
        sleep(pace.look).await;
    }
}

struct Export<'a> {
    cx: &'a Cx,
    hosts: &'a dyn Hosts,
    pace: Pace,
    copies: HashMap<Key, Copy>,
    /// By the connection's ID.
    sinks: HashMap<String, Arc<Sink>>,
    /// How far each log was sent, also for a deleted connection, which may come back.
    positions: BTreeMap<String, Position>,
    /// As they are in the database.
    saved: BTreeMap<String, Position>,
    room: Arc<Semaphore>,
    failing_room: Arc<Semaphore>,
    saved_at: Instant,
}

/// One container's log on its way to one target.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    container: String,
    connection: String,
}

impl Key {
    fn name(&self) -> String {
        format!("{} {}", self.container, self.connection)
    }
}

struct Copy {
    service_id: String,
    server_id: String,
    /// Everything before it was sent.
    at: Arc<Mutex<Position>>,
    task: Option<Task>,
    /// How often the container had been restarted when its log was read to the end.
    read_to_end: Option<u32>,
    /// Whether the target took lines since the connection was opened.
    arrived: bool,
    failing: Option<Failing>,
}

struct Task {
    handle: JoinHandle<End>,
    started_at: Position,
    restarts: u32,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Clone, Copy)]
struct Failing {
    since: Instant,
    tries: u32,
    again: Instant,
}

/// A service whose log goes somewhere.
struct Wanted {
    server_id: String,
    slug: String,
    /// Each with the time since when it gets the lines.
    connections: Vec<(rows::Model, i64)>,
}

impl Export<'_> {
    /// `false` when no service has a target any more.
    async fn look(&mut self) -> Result<bool> {
        let targets = targets::all(self.cx.db.read()).await?;
        if targets.is_empty() {
            return Ok(false);
        }
        let connections: BTreeSet<String> =
            targets.values().flat_map(|targets| targets.keys().cloned()).collect();
        let mut wanted = HashMap::new();
        for (service_id, targets) in targets {
            if let Some(service) = self.wanted(&service_id, targets).await? {
                wanted.insert(service_id, service);
            }
        }
        self.open_sinks(&wanted).await;
        self.reap().await;
        self.copy(&wanted, &connections).await;
        self.report(&wanted).await?;
        if self.saved_at.elapsed() >= self.pace.save {
            self.save().await?;
        }
        Ok(true)
    }

    /// `None` for a service in the bin.
    async fn wanted(&self, service_id: &str, targets: targets::Targets) -> Result<Option<Wanted>> {
        let db = self.cx.db.read();
        let found = match Found::find_active(db, service_id).await {
            Err(Error::NotFound { .. }) => return Ok(None),
            found => found?,
        };
        let connections = rows::Entity::find()
            .filter(rows::Column::TeamId.eq(found.place.project.team_id))
            .filter(rows::Column::Kind.eq(ConnectionKind::Logs))
            .filter(rows::Column::Id.is_in(targets.keys()))
            .all(db)
            .await?;
        let since = |row: rows::Model| {
            let since = targets.get(&row.id).copied().unwrap_or_default();
            (row, since)
        };
        Ok(Some(Wanted {
            server_id: found.service.server_id,
            slug: found.service.slug,
            connections: connections.into_iter().map(since).collect(),
        }))
    }

    /// Opens new connections, and changed ones again.
    async fn open_sinks(&mut self, wanted: &HashMap<String, Wanted>) {
        let rows: BTreeMap<&str, &rows::Model> = wanted
            .values()
            .flat_map(|service| &service.connections)
            .map(|(row, _)| (&*row.id, row))
            .collect();
        let same = |id: &str, settings: &Sealed| {
            rows.get(id).is_some_and(|row| row.settings_sealed == *settings)
        };
        self.sinks.retain(|id, sink| same(id, &sink.settings));
        let sinks = &self.sinks;
        for (key, copy) in &mut self.copies {
            if !sinks.contains_key(&key.connection) {
                (copy.task, copy.failing, copy.arrived) = (None, None, false);
            }
        }
        for (id, row) in rows {
            if self.sinks.contains_key(id) {
                continue;
            }
            match connections::open::<dyn LogSink>(self.cx, row).await {
                Ok(open) => {
                    let sink = Sink::new(open, row.settings_sealed.clone());
                    self.sinks.insert(id.to_owned(), Arc::new(sink));
                }
                Err(error) => tracing::warn!("the log target {id} does not open: {error}"),
            }
        }
    }

    /// Looks at the tasks that ended, and at what the others have done.
    async fn reap(&mut self) {
        for (key, copy) in &mut self.copies {
            let Some(task) = &mut copy.task else { continue };
            let at = *lock(&copy.at);
            if at != task.started_at {
                (copy.arrived, copy.failing) = (true, None);
            }
            if !task.handle.is_finished() {
                continue;
            }
            let end = (&mut task.handle).await;
            match end {
                Ok(End::Read) => copy.read_to_end = Some(task.restarts),
                // The server or the container is gone, or Docker started again.
                Ok(End::Unreadable(error)) => {
                    tracing::debug!("the log of {} broke off: {error}", key.container);
                }
                Ok(End::Refused { error, after, lines }) => {
                    let now = Instant::now();
                    let failing = copy.failing.get_or_insert_with(|| {
                        tracing::warn!("the log target {} fails: {error}", key.connection);
                        Failing { since: now, tries: 0, again: now }
                    });
                    let wait = self.pace.first_wait * 2_u32.pow(failing.tries.min(10));
                    failing.again = now + wait.min(self.pace.longest_wait);
                    failing.tries += 1;
                    if failing.since.elapsed() >= self.pace.give_up {
                        tracing::warn!(
                            "gave up sending {lines} lines of {} to {}: {error}",
                            copy.service_id,
                            key.connection
                        );
                        *lock(&copy.at) = after;
                        failing.since = now;
                    }
                }
                Err(crash) => tracing::error!("sending a log crashed: {crash}"),
            }
            copy.task = None;
        }
    }

    /// Starts what is missing and ends what is no longer wanted.
    /// `connections` are all that are in a setting, deleted ones too.
    async fn copy(&mut self, wanted: &HashMap<String, Wanted>, connections: &BTreeSet<String>) {
        let servers: BTreeSet<&str> = wanted.values().map(|service| &*service.server_id).collect();
        let hosts = self.hosts;
        let lists = join_all(servers.into_iter().map(|id| async move {
            let list = async {
                let host = hosts.host(id).await?;
                let containers = host.list().await?;
                Ok::<_, Error>((host, containers))
            };
            match timeout(LONGEST_LIST, list).await {
                Ok(Ok(found)) => (id, Some(found)),
                // Monitoring tells the team about a lost server.
                _ => (id, None),
            }
        }))
        .await;

        let mut seen = BTreeSet::new();
        let mut listed = BTreeSet::new();
        let mut silent = BTreeSet::new();
        for (server_id, found) in lists {
            let Some((host, containers)) = found else {
                silent.insert(server_id);
                continue;
            };
            for container in containers {
                listed.insert(container.id.clone());
                let Some(service_id) = container.labels.get(SERVICE) else { continue };
                // What a command wrote is only for those who may run one.
                if commands::run_of(&container).is_some() {
                    continue;
                }
                let service = wanted.get(service_id).filter(|one| one.server_id == server_id);
                let Some(service) = service else { continue };
                for (row, since) in &service.connections {
                    let key = Key { container: container.id.clone(), connection: row.id.clone() };
                    seen.insert(key.name());
                    self.start(key, service_id, service, *since, &container, &host);
                }
            }
        }
        let still_wanted = |key: &Key, copy: &Copy| {
            wanted.get(&copy.service_id).is_some_and(|service| {
                service.connections.iter().any(|(row, _)| row.id == key.connection)
            })
        };
        let positions = &mut self.positions;
        self.copies.retain(|key, copy| {
            let hidden = silent.contains(&*copy.server_id) && still_wanted(key, copy);
            let keep = seen.contains(&key.name()) || hidden;
            if !keep {
                positions.insert(key.name(), *lock(&copy.at));
            }
            keep
        });
        // Whether the others still exist is only known once every server has answered.
        if silent.is_empty() {
            self.positions.retain(|name, _| {
                name.split_once(' ').is_some_and(|(container, connection)| {
                    listed.contains(container) && connections.contains(connection)
                })
            });
        }
    }

    fn start(
        &mut self,
        key: Key,
        service_id: &str,
        service: &Wanted,
        since: i64,
        container: &ContainerState,
        host: &Arc<dyn Host>,
    ) {
        let positions = &self.positions;
        let copy = self.copies.entry(key.clone()).or_insert_with(|| {
            let start = Position { at_ms: since, lines: 0 };
            let at = positions.get(&key.name()).copied().unwrap_or(start).max(start);
            Copy {
                service_id: service_id.to_owned(),
                server_id: service.server_id.clone(),
                at: Arc::new(Mutex::new(at)),
                task: None,
                read_to_end: None,
                arrived: false,
                failing: None,
            }
        });
        // One that crashes again and again may never be seen running.
        let nothing_new = !container.running && copy.read_to_end == Some(container.restarts);
        let waits = copy.failing.is_some_and(|failing| failing.again > Instant::now());
        if copy.task.is_some() || nothing_new || waits {
            return;
        }
        let Some(sink) = self.sinks.get(&key.connection) else { return };
        let follow = Follow {
            cx: self.cx.clone(),
            host: host.clone(),
            labels: container.labels.clone(),
            container: key.container,
            service_id: service_id.to_owned(),
            connection_id: key.connection,
            source: service.slug.clone(),
            sink: sink.clone(),
            at: copy.at.clone(),
            gather: self.pace.gather,
            longest_send: self.pace.longest_send,
            room: self.room.clone(),
            failing_room: self.failing_room.clone(),
        };
        copy.task = Some(Task {
            started_at: *lock(&copy.at),
            restarts: container.restarts,
            handle: tokio::spawn(follow.run()),
        });
    }

    /// Shows on the connection whether lines arrive.
    async fn report(&self, wanted: &HashMap<String, Wanted>) -> Result<()> {
        let mut said = BTreeSet::new();
        for (row, _) in wanted.values().flat_map(|service| &service.connections) {
            if !said.insert(&row.id) {
                continue;
            }
            let copies = || {
                let mine = |(key, _): &(&Key, &Copy)| key.connection == row.id;
                self.copies.iter().filter(mine).map(|(_, copy)| copy)
            };
            let status = if !self.sinks.contains_key(&row.id)
                || copies().any(|copy| copy.failing.is_some())
            {
                FAILING
            } else if copies().any(|copy| copy.arrived) {
                OK
            } else {
                continue;
            };
            if row.status == status {
                continue;
            }
            let tx = self.cx.db.begin_write().await?;
            rows::Entity::update_many()
                .col_expr(rows::Column::Status, Expr::value(status))
                .filter(rows::Column::Id.eq(&row.id))
                // Changed since. Then this says nothing about the new settings.
                .filter(rows::Column::SettingsSealed.eq(row.settings_sealed.clone()))
                .exec(&*tx)
                .await?;
            tx.commit().await?;
        }
        Ok(())
    }

    async fn save(&mut self) -> Result<()> {
        let now = self.copies.iter().map(|(key, copy)| (key.name(), *lock(&copy.at)));
        self.positions.extend(now);
        if self.positions != self.saved {
            store(self.cx, Some(&self.positions)).await?;
            self.saved = self.positions.clone();
        }
        self.saved_at = Instant::now();
        Ok(())
    }
}

fn lock(at: &Mutex<Position>) -> std::sync::MutexGuard<'_, Position> {
    at.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Nothing readable means that every log starts where its target was added.
async fn load(cx: &Cx) -> Result<BTreeMap<String, Position>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(POSITIONS));
    let value = row.one(cx.db.read()).await?.and_then(|row| row.value);
    Ok(value.and_then(|value| serde_json::from_value(value.0).ok()).unwrap_or_default())
}

async fn forget(cx: &Cx) -> Result<()> {
    store(cx, None).await
}

async fn store(cx: &Cx, positions: Option<&BTreeMap<String, Position>>) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    settings::Entity::delete_many().filter(settings::Column::Key.eq(POSITIONS)).exec(&*tx).await?;
    if let Some(positions) = positions {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(POSITIONS.to_owned()),
            value: Set(Some(Json(json!(positions)))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await?;
    }
    tx.commit().await
}
