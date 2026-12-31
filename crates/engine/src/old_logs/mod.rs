//! Saves what services write to their logs, so that people can search in it later, also in what a
//! version wrote that is gone.
//!
//! Each container has a task that follows its log and saves the lines in batches. The values of
//! secrets are taken out before, and if they cannot be read, nothing is saved. Docker keeps the last
//! 30 MB of each log, so nothing is lost while engine restarts. Everything has a limit: the time, the
//! room of one service, the room of all together, and the disk space that stays free.
//!
//! The files are on Podnest's own server, also for services on other servers. While it is off
//! everywhere, only one small question to the database is left.

mod store;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, future::join_all};
use podnest_actions::{
    Cx,
    areas::{
        old_logs::{CLEAR, Keep, MOST_BYTES, MOST_BYTES_TOGETHER, SavedLine, all, of},
        services::Found,
        spread, swarm,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{environments, projects, services},
    kinds::ServiceKind,
    queue::JobKind,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, JoinType, QueryFilter, QuerySelect},
};
use tokio::{
    sync::Semaphore,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

pub use self::store::{Limits, Store};
use crate::{
    Engine,
    compose::COMPOSE,
    deploy::{DEPLOY, SERVICE},
    hide::{Hidden, of_container},
    host::{CHECK, ContainerState, Host, RESERVED_BYTES},
    log_export::follow::{Position, gather},
    monitoring::Hosts,
    work::{Every, Handler},
};

inventory::submit! {
    Every {
        name: "old_logs",
        seconds: Pace::NORMAL.look.as_secs(),
        run: |engine| Box::pin(async move {
            run(&engine.cx, &engine.servers, store(&engine), Pace::NORMAL).await
        }),
    }
}

inventory::submit! {
    Every {
        name: "old_logs.tidy",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { tidy(&engine.cx, &store(&engine)).await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: CLEAR,
        run: |engine, job, _| Box::pin(async move {
            let id = job.payload["service_id"].as_str().unwrap_or_default();
            match of(engine.cx.db.read(), id).await? {
                Some(keep) => store(&engine).tidy(id, Some(keep), engine.cx.clock.now_ms()).await,
                // It is gone for good, and the next clean-up finds its files.
                None => Ok(()),
            }
        }),
    }
}

/// A container, with the server it is on.
type OnServer<'a> = (&'a str, &'a Arc<dyn Host>, &'a ContainerState);

const LIMITS: Limits = Limits {
    file: 4 * 1024 * 1024,
    service: MOST_BYTES,
    together: MOST_BYTES_TOGETHER,
    free: RESERVED_BYTES,
};

fn store(engine: &Engine) -> Store {
    Store::new(engine.config.data_dir.clone(), LIMITS)
}

/// Batches of all services that are in memory at the same time. Each is less than 1 MB.
const AT_ONCE: usize = 4;
/// How long to wait for a line that is not there yet, while a batch is in memory.
const MORE_LINES: Duration = Duration::from_millis(20);
/// One server that does not answer must not hold up the others.
const LONGEST_LIST: Duration = Duration::from_secs(10);
const LONGEST_OPEN: Duration = Duration::from_secs(15);
/// Of the ID of a container and of a service in a Compose file, in characters.
const LONGEST_NAME: usize = 100;

/// How often, how long and how many. Tests are faster.
#[derive(Clone, Copy)]
pub struct Pace {
    /// Between two looks for new containers and changed settings.
    pub look: Duration,
    /// How long lines are collected before they are saved together. They wait in Docker. So one
    /// container gives at most one batch in this time, which limits what a very busy one costs.
    pub gather: Duration,
    /// After a batch that could not be saved.
    pub again: Duration,
    /// Between two times that the room of all services together is measured.
    pub measure: Duration,
    /// Containers of one service that are followed at the same time.
    pub containers: usize,
}

impl Pace {
    pub const NORMAL: Self = Self {
        look: Duration::from_secs(5),
        gather: Duration::from_millis(500),
        again: Duration::from_secs(60),
        measure: Duration::from_secs(60),
        containers: 50,
    };
}

/// Saves logs for as long as it is on for a service. If it is off everywhere, it ends at once.
pub async fn run(cx: &Cx, hosts: &dyn Hosts, store: Store, pace: Pace) -> Result<()> {
    let mut keeper = Keeper {
        cx,
        hosts,
        store,
        pace,
        copies: HashMap::new(),
        room: Arc::new(Semaphore::new(AT_ONCE)),
    };
    let mut measured = Instant::now();
    loop {
        match keeper.look().await {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            // The database may be busy or away. What runs goes on.
            Err(error) => tracing::error!("could not look for logs to save: {error}"),
        }
        if measured.elapsed() >= pace.measure {
            if let Err(error) = shorten(cx, &keeper.store).await {
                tracing::error!("could not shorten the older logs: {error}");
            }
            measured = Instant::now();
        }
        sleep(pace.look).await;
    }
}

/// Deletes what is too old, was cleared, or belongs to services that are gone.
pub async fn tidy(cx: &Cx, store: &Store) -> Result<()> {
    let services = store.services()?;
    if services.is_empty() {
        return Ok(());
    }
    // Asked after the folders were listed, so that one of a new service is never taken for old.
    let keeps = all(cx.db.read()).await?;
    for service in services {
        // The others still need their turn.
        if let Err(error) =
            store.tidy(&service, keeps.get(&service).copied(), cx.clock.now_ms()).await
        {
            tracing::warn!("the older logs of {service} could not be cleaned up: {error}");
        }
    }
    shorten(cx, store).await
}

async fn shorten(cx: &Cx, store: &Store) -> Result<()> {
    let services = store.services()?;
    store.shorten_all(&teams(cx.db.read(), services).await?).await
}

/// Whose each service is, also one that is in the bin.
async fn teams(db: &impl ConnectionTrait, ids: Vec<String>) -> Result<HashMap<String, String>> {
    let environment = services::Entity::belongs_to(environments::Entity)
        .from(services::Column::EnvironmentId)
        .to(environments::Column::Id)
        .into();
    let project = environments::Entity::belongs_to(projects::Entity)
        .from(environments::Column::ProjectId)
        .to(projects::Column::Id)
        .into();
    let rows = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .column(projects::Column::TeamId)
        .join(JoinType::InnerJoin, environment)
        .join(JoinType::InnerJoin, project)
        .filter(services::Column::Id.is_in(ids))
        .into_tuple::<(String, String)>();
    Ok(rows.all(db).await?.into_iter().collect())
}

struct Keeper<'a> {
    cx: &'a Cx,
    hosts: &'a dyn Hosts,
    store: Store,
    pace: Pace,
    /// By the container's ID.
    copies: HashMap<String, Copy>,
    room: Arc<Semaphore>,
}

/// One container's log on its way to the disk.
struct Copy {
    service_id: String,
    server_id: String,
    keep: Keep,
    task: Option<Task>,
    /// How often the container had been restarted when its log was read to the end.
    read_to_end: Option<u32>,
    /// After an error, until its log is read to the end.
    again: Option<Instant>,
}

struct Task {
    handle: JoinHandle<Result<()>>,
    restarts: u32,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct Wanted {
    is_database: bool,
    slug: String,
    keep: Keep,
    servers: BTreeSet<String>,
}

impl Wanted {
    /// Whether what a container writes is the log of this service. Others that Podnest starts for
    /// it, such as for a move or a command, have only the label
    /// of the service.
    fn is_log(&self, container: &ContainerState) -> bool {
        let labels = &container.labels;
        // One that only checks a backup holds a copy of the data and says nothing new.
        !labels.contains_key(CHECK)
            && container.id.len() <= LONGEST_NAME
            && match self.is_database {
                true => container.name == self.slug,
                false => labels.contains_key(DEPLOY) || labels.contains_key(COMPOSE),
            }
    }
}

impl Keeper<'_> {
    /// `false` when it is off everywhere.
    async fn look(&mut self) -> Result<bool> {
        let db = self.cx.db.read();
        let mut wanted = BTreeMap::new();
        let mut on = false;
        for (id, keep) in all(db).await? {
            if !keep.on {
                continue;
            }
            on = true;
            let found = match Found::find_active(db, &id).await {
                // It is in the bin.
                Err(Error::NotFound { .. }) => continue,
                found => found?,
            };
            let mut servers = BTreeSet::from([found.service.server_id]);
            servers.extend(spread::copies_of(db, &id).await?);
            servers.extend(swarm::placed(db, &id).await?.into_iter().flat_map(|on| on.servers));
            wanted.insert(
                id,
                Wanted {
                    is_database: found.service.kind == ServiceKind::Database,
                    slug: found.service.slug,
                    keep,
                    servers,
                },
            );
        }
        self.reap().await;
        self.copy(&wanted).await;
        Ok(on)
    }

    /// Looks at the tasks that ended.
    async fn reap(&mut self) {
        for (container, copy) in &mut self.copies {
            let Some(task) = copy.task.as_mut().filter(|task| task.handle.is_finished()) else {
                continue;
            };
            match (&mut task.handle).await {
                Ok(Ok(())) => (copy.read_to_end, copy.again) = (Some(task.restarts), None),
                Ok(Err(error)) => {
                    tracing::warn!("the log of {} is not saved: {error}", copy.service_id);
                    copy.again = Some(Instant::now() + self.pace.again);
                }
                Err(crash) => {
                    tracing::error!("saving the log of the container {container} crashed: {crash}");
                    copy.again = Some(Instant::now() + self.pace.again);
                }
            }
            copy.task = None;
        }
    }

    /// Starts what is missing and ends what is no longer wanted.
    async fn copy(&mut self, wanted: &BTreeMap<String, Wanted>) {
        let servers: BTreeSet<&str> =
            wanted.values().flat_map(|service| &service.servers).map(String::as_str).collect();
        let hosts = self.hosts;
        let lists = join_all(servers.into_iter().map(|id| async move {
            let list = async {
                let host = hosts.host(id).await?;
                let containers = host.list().await?;
                Ok::<_, Error>((host, containers))
            };
            // Monitoring tells the team about a lost server.
            (id, timeout(LONGEST_LIST, list).await.ok().and_then(Result::ok))
        }))
        .await;

        let mut seen = BTreeSet::new();
        let mut silent = BTreeSet::new();
        let mut by_service: BTreeMap<&str, Vec<OnServer>> = BTreeMap::new();
        for (server_id, found) in &lists {
            let Some((host, containers)) = found else {
                silent.insert(*server_id);
                continue;
            };
            for container in containers {
                let Some(service_id) = container.labels.get(SERVICE) else { continue };
                let wants = wanted
                    .get(service_id)
                    .is_some_and(|one| one.servers.contains(*server_id) && one.is_log(container));
                if wants {
                    seen.insert(&*container.id);
                    let of = by_service.entry(service_id).or_default();
                    of.push((server_id, host, container));
                }
            }
        }
        self.copies.retain(|container, copy| {
            // A changed setting begins again, from where it is on the disk.
            wanted.get(&copy.service_id).is_some_and(|service| service.keep == copy.keep)
                && (seen.contains(&**container) || silent.contains(&*copy.server_id))
        });
        for (service_id, mut containers) in by_service {
            // IDs of deploys sort by their time. So the lines of old versions come before newer
            // ones when all of them are read for the first time.
            containers.sort_by_key(|(_, _, one)| {
                (one.running || one.restarting, one.labels.get(DEPLOY), &one.name)
            });
            let service = &wanted[service_id];
            for (server_id, host, container) in containers {
                let reads = self.start(service_id, service, server_id, host, container);
                if reads && !container.running && !container.restarting {
                    // The next one waits until this one is read to its end.
                    break;
                }
            }
        }
    }

    /// Whether others wait until its log is read. They do not wait for one that had an error: a few
    /// that never work would try again in turn, and the others would never be read.
    fn start(
        &mut self,
        service_id: &str,
        service: &Wanted,
        server_id: &str,
        host: &Arc<dyn Host>,
        container: &ContainerState,
    ) -> bool {
        // All that run count, wherever they are in the list. A server that a team owns could else
        // show new ones that come first, again and again.
        let running = |copy: &&Copy| copy.service_id == service_id && copy.task.is_some();
        let is_full = self.copies.values().filter(running).count() >= self.pace.containers;
        let copy = self.copies.entry(container.id.clone()).or_insert_with(|| Copy {
            service_id: service_id.to_owned(),
            server_id: server_id.to_owned(),
            keep: service.keep,
            task: None,
            read_to_end: None,
            again: None,
        });
        if copy.task.is_some() {
            return copy.again.is_none();
        }
        let nothing_new = !container.running && copy.read_to_end == Some(container.restarts);
        if is_full || nothing_new || copy.again.is_some_and(|again| again > Instant::now()) {
            return false;
        }
        // It stands in every line, and a server that a team owns can answer with anything.
        let source = container.labels.get(COMPOSE).unwrap_or(&service.slug);
        let source = source.chars().take(LONGEST_NAME).collect();
        let follow = Follow {
            cx: self.cx.clone(),
            host: host.clone(),
            store: self.store.clone(),
            service_id: service_id.to_owned(),
            container: container.id.clone(),
            labels: container.labels.clone(),
            source,
            oldest: service.keep.since.max(service.keep.oldest(self.cx.clock.now_ms())),
            clears: service.keep.clears,
            pace: self.pace,
            room: self.room.clone(),
        };
        let task = Task { restarts: container.restarts, handle: tokio::spawn(follow.run()) };
        copy.task = Some(task);
        copy.again.is_none()
    }
}

struct Follow {
    cx: Cx,
    host: Arc<dyn Host>,
    store: Store,
    service_id: String,
    container: String,
    /// They say whose secrets its log may hold.
    labels: BTreeMap<String, String>,
    source: String,
    /// Lines from before are left out.
    oldest: i64,
    clears: u64,
    pace: Pace,
    room: Arc<Semaphore>,
}

impl Follow {
    /// Ends well when the container stopped and all of its lines are saved.
    async fn run(self) -> Result<()> {
        let saved = self.store.position(&self.service_id, &self.container).await?;
        let mut at = saved.max(Position { at_ms: self.oldest, lines: 0 });
        let open = timeout(LONGEST_OPEN, self.host.logs(&self.container, at.at_ms, true));
        let log = open.await.map_err(|_| Error::conflict("The log did not open in time."))??;
        let (start, mut known) = (at.at_ms, at.lines);
        let log = log.filter(move |line| {
            let is_known = known > 0 && line.as_ref().is_ok_and(|line| line.at_ms == start);
            if is_known {
                known -= 1;
            }
            std::future::ready(!is_known)
        });
        let mut log = log.fuse();
        let mut hidden: Vec<Hidden> = Vec::new();
        while let Some(first) = log.next().await {
            let first = first?;
            sleep(self.pace.gather).await;
            let _room = self.room.acquire().await;
            let (lines, broke) = gather(first, &mut log, MORE_LINES).await;
            lines.iter().for_each(|line| at.pass(line));
            // Asked after the lines were read. So a password that is new in them is known here.
            if hidden.is_empty() || !self.labels.contains_key(DEPLOY) {
                let now = of_container(&self.cx, &self.labels).await?;
                // The one before stays too, because lines can be older than a change.
                hidden = hidden.pop().into_iter().chain([now]).collect();
            }
            let deploy_id = self.labels.get(DEPLOY);
            let lines = lines.into_iter().map(|line| SavedLine {
                at_ms: line.at_ms,
                source: self.source.clone(),
                stream: line.stream,
                deploy_id: deploy_id.cloned(),
                text: hidden.iter().fold(line.text, |text, hidden| hidden.hide(&text)),
            });
            let lines = lines.collect();
            self.store.add(&self.service_id, &self.container, lines, at, self.clears).await?;
            if let Some(error) = broke {
                return Err(error);
            }
        }
        Ok(())
    }
}
