//! Runs the databases that people create for their apps.
//!
//! Podnest's own tables say what should run, and `Databases::apply` makes Docker match them. It can
//! be interrupted at any point and called again, so every change to a database is the same two
//! steps: save it, then `apply`.

pub(crate) mod download;
mod guard;
mod jobs;
mod misplaced;
mod place;
mod port;
pub mod tunnel;
mod volume;

pub(crate) use jobs::{on, shell};

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow};
use futures_util::{StreamExt, stream};
use podnest_actions::areas::{
    databases::{self as area, Settings, password_place},
    deploys::Hidden,
};
use podnest_core::{ContainerSpec, Error, OrInternal, Port, Result, Secret, SecretBox};
use podnest_db::{
    Db,
    entities::{certificates, databases, jobs as job_rows, services, volumes},
    kinds::{JobKind, JobState, ServiceKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    values::Sealed,
};
use podnest_integrations::{
    Settings as ProviderSettings,
    databases::{DatabaseEngine, DbSpec},
};
use sha2::{Digest, Sha256};
use tokio::{
    sync::OwnedMutexGuard,
    time::{Instant, sleep},
};

use self::download::Image;
use crate::{
    host::{ContainerState, Host, logs::newest_lines},
    server_safety::Shell,
};

/// The service a container belongs to.
const SERVICE: &str = "dev.podnest.service";
/// What the container was made from. If it no longer fits, the container is replaced.
const MADE_FROM: &str = "dev.podnest.made-from";

/// The port that a container has open to the internet.
const PUBLIC_PORT: &str = "dev.podnest.public-port";

/// Whether that port uses TLS.
const PUBLIC_TLS: &str = "dev.podnest.public-tls";

/// Databases write their data to the disk before they stop, which can take a while.
const GRACE: Duration = Duration::from_secs(60);
const ASK_EVERY: Duration = Duration::from_millis(500);
/// After this many crashes it will not start by itself.
const MOST_CRASHES: u32 = 3;
const REPAIR_AT_ONCE: usize = 4;

/// A database with everything needed to talk to it. The commands of `engine` run in the container
/// named `spec.name`.
pub struct OpenDatabase {
    pub engine: Box<dyn DatabaseEngine>,
    pub spec: DbSpec,
}

#[derive(Debug, Default)]
pub struct Repaired {
    /// The services whose database was started, replaced, stopped or removed, without anybody having
    /// asked for that just now.
    pub repaired: Vec<String>,
    /// The services that need a person, and why.
    pub failed: Vec<(String, Error)>,
}

/// The databases on one server.
pub struct Databases {
    db: Db,
    secrets: Arc<SecretBox>,
    host: Arc<dyn Host>,
    /// The server of `host`. A database that moved to another one is left alone.
    server_id: Option<String>,
    /// The way to the server itself, for the lists of addresses. Without it they are only checked.
    shell: Option<Shell>,
    /// How long a database may take until it answers.
    pub patience: Duration,
}

/// The rows of one database.
struct Rows {
    service: services::Model,
    database: databases::Model,
    volume: volumes::Model,
    /// Only while it is open to the internet with TLS.
    certificate: Option<certificates::Model>,
    settings: Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    Running,
    Stopped,
    Gone,
}

impl Rows {
    fn wanted(&self) -> Wanted {
        match self.settings.stopped {
            _ if self.service.deleted_at.is_some() => Wanted::Gone,
            true => Wanted::Stopped,
            false => Wanted::Running,
        }
    }

    /// Changes whenever the container must be replaced. It is a label, so it only holds a
    /// fingerprint, and of the password only the sealed form goes into it.
    fn made_from(&self) -> String {
        // The firewall keeps the list of addresses, so a new one needs no restart.
        let Settings { limits, stopped: _, restarted_at, allowed: _ } = &self.settings;
        let sealed = self.database.password_sealed.as_ref().map(Sealed::as_str);
        let parts = (
            (&self.database.engine, &self.database.version, sealed),
            (self.database.public_port, self.database.tls),
            (&limits.image, limits.memory_mb, limits.cpu_milli, restarted_at),
        );
        let mut parts = format!("{parts:?}");
        // Databases without any must not restart because of an update of Podnest.
        if !limits.options.is_empty() {
            parts.push_str(&format!("{:?}", limits.options));
        }
        Sha256::digest(parts).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Whether nothing needs to be done.
    fn fits(&self, state: Option<&ContainerState>) -> bool {
        match (self.wanted(), state) {
            (Wanted::Gone, state) => state.is_none(),
            (Wanted::Stopped, state) => state.is_none_or(|state| !state.running),
            (Wanted::Running, None) => false,
            (Wanted::Running, Some(state)) => {
                self.is_current(state)
                    && self.database.next_password_sealed.is_none()
                    && self.volume.marker_id.is_some()
            }
        }
    }

    fn is_current(&self, state: &ContainerState) -> bool {
        state.running && state.labels.get(MADE_FROM) == Some(&self.made_from())
    }

    /// Whether the internet still reaches it in a way that nobody wants anymore. Also when it does not
    /// run right now, because Docker keeps starting one that crashes.
    fn is_too_open(&self, state: &ContainerState) -> bool {
        let Some(port) = state.labels.get(PUBLIC_PORT) else { return false };
        let wanted = self.database.public_port.map(|port| port.to_string());
        let plain = state.labels.get(PUBLIC_TLS).is_none_or(|tls| tls != "true");
        wanted.as_ref() != Some(port) || (self.database.tls && plain)
    }

    /// Docker keeps trying to start it. Starting it from here would only throw its log away.
    fn keeps_crashing(&self, state: Option<&ContainerState>) -> bool {
        self.wanted() == Wanted::Running
            && state.is_some_and(|state| {
                !state.running
                    && state.restarts > 0
                    && state.labels.get(MADE_FROM) == Some(&self.made_from())
            })
    }
}

impl Databases {
    pub fn new(db: Db, secrets: Arc<SecretBox>, host: Arc<dyn Host>) -> Self {
        Self { db, secrets, host, server_id: None, shell: None, patience: Duration::from_secs(180) }
    }

    /// With the way to the server itself, which the lists of addresses need.
    pub fn with_shell(self, shell: Shell) -> Self {
        Self { shell: Some(shell), ..self }
    }

    /// Makes Docker match what is saved about a database: starts, replaces, stops or removes its
    /// container, and gives it a new password. Its data is never removed.
    ///
    /// Returns when the database answers. The error is written for the person who owns it.
    pub async fn apply(&self, service_id: &str) -> Result<()> {
        let _only_one = hold(service_id).await;
        let now = self.rows(service_id).await?.service.server_id;
        if self.server_id.as_ref().is_some_and(|server_id| *server_id != now) {
            return Ok(());
        }
        self.apply_held(service_id).await
    }

    /// The same for whoever has `hold`. It does not ask on which server the database belongs.
    pub(crate) async fn apply_held(&self, service_id: &str) -> Result<()> {
        let mut rows = self.rows(service_id).await?;
        let state = self.host.state(&rows.service.slug).await?;
        if let Some(state) = &state
            && state.labels.get(SERVICE).map(String::as_str) != Some(service_id)
        {
            return Err(Error::conflict(format!(
                "Another container on this server is already named {}.",
                rows.service.slug
            )));
        }
        match (rows.wanted(), state) {
            (Wanted::Gone, Some(state)) => match self.check_old(&rows, &state).await {
                Ok(()) => self.remove(&state).await,
                // It can still come back from the bin. Emptying the bin removes it.
                Err(Error::Conflict { .. }) => self.host.stop(&state.id, GRACE).await,
                Err(error) => Err(error),
            },
            (Wanted::Stopped, Some(state)) => self.host.stop(&state.id, GRACE).await,
            (Wanted::Gone | Wanted::Stopped, None) => Ok(()),
            (Wanted::Running, state) => {
                if let Some(old) = &state
                    && !rows.is_current(old)
                    && let Err(error) = self.check_old(&rows, old).await
                {
                    return self.keep(&rows, old, error).await;
                }
                // Such as after going back to a volume that knows only an older password. Nobody may use
                // that one, so the change comes before the network.
                let is_closed = match &state {
                    Some(state) => !rows.is_current(state) && !rows.is_too_open(state),
                    None => rows.volume.marker_id.is_some(),
                };
                let state = if rows.database.next_password_sealed.is_some() && is_closed {
                    self.start_alone(service_id).await?;
                    self.change_password(&mut rows).await?;
                    self.host.state(&rows.service.slug).await?
                } else {
                    state
                };
                self.run(&mut rows, state).await?;
                if rows.database.next_password_sealed.is_some() {
                    self.change_password(&mut rows).await?;
                    // Some databases read their password at every start, so the old one must not
                    // stay in the container's settings.
                    let state = self.host.state(&rows.service.slug).await?;
                    self.run(&mut rows, state).await?;
                }
                Ok(())
            }
        }
    }

    /// Downloads what it needs to run on this server.
    pub(crate) async fn download(&self, service_id: &str) -> Result<()> {
        let rows = self.rows(service_id).await?;
        let (_, image) = Self::container(&rows, &self.open_rows(&rows)?)?;
        download::image(&self.db, &*self.host, service_id, &image).await
    }

    /// Stops the database and removes its container, but not its data. The caller has `hold`.
    pub(crate) async fn take_down(&self, service_id: &str) -> Result<()> {
        let rows = self.rows(service_id).await?;
        match self.host.state(&rows.service.slug).await? {
            Some(state) if state.labels.get(SERVICE).is_some_and(|id| id == service_id) => {
                self.check_old(&rows, &state).await?;
                self.remove(&state).await
            }
            _ => Ok(()),
        }
    }

    /// Starts it again without a network, so that nobody changes its data any more. The container keeps
    /// its name, so whatever happens, the next `apply` replaces it before anything else uses the
    /// volume. The caller has `hold`.
    pub(crate) async fn start_alone(&self, service_id: &str) -> Result<OpenDatabase> {
        let rows = self.rows(service_id).await?;
        let mut open = self.open_rows(&rows)?;
        open.spec.tls = None;
        let (mut spec, image) = Self::container(&rows, &open)?;
        spec.offline = true;
        spec.aliases.clear();
        spec.ports.clear();
        for label in [MADE_FROM, PUBLIC_PORT, PUBLIC_TLS] {
            spec.labels.remove(label);
        }
        image.get(&*self.host).await?;
        place::check_new(&*self.host, &*open.engine, &spec, &rows.volume.id).await?;
        self.take_down(service_id).await?;
        if let Some(marker) = &rows.volume.marker_id {
            volume::check(&*self.host, &spec, &rows.volume.id, marker).await?;
        }
        image.start(&*self.host, &spec).await?;
        let next = self.next(&rows, &open)?;
        self.wait(&rows, &open, next.as_ref()).await?;
        Ok(open)
    }

    pub(crate) async fn has_container(&self, service_id: &str) -> Result<bool> {
        let slug = self.rows(service_id).await?.service.slug;
        Ok(self.host.state(&slug).await?.is_some())
    }

    /// Whether it runs and answers, so that apps may have saved something in it.
    pub(crate) async fn answers(&self, service_id: &str) -> Result<bool> {
        let open = self.open(service_id).await?;
        let Some(state) = self.host.state(&open.spec.name).await? else { return Ok(false) };
        let ready = open.engine.ready(&open.spec);
        Ok(state.running
            && self.host.exec_with(&state.id, &ready).await.is_ok_and(|out| out.exit_code == 0))
    }

    /// Leaves a mark in the volume of a database that runs under this name, before it is used.
    pub(crate) async fn mark(&self, open: &OpenDatabase, volume: &volumes::Model) -> Result<()> {
        let spec = open.engine.container(&open.spec)?;
        volume::mark(&self.db, &*self.host, &spec, volume).await?;
        Ok(())
    }

    /// Fails if a new database that runs under this name keeps its data outside of its volume.
    pub(crate) async fn check_place(&self, open: &OpenDatabase) -> Result<()> {
        match place::check_old(&*self.host, &*open.engine, &open.spec.name).await {
            Err(Error::Conflict { .. }) => Err(Error::conflict(
                "The new image keeps its data in another folder than the new version, so the data \
                 would be lost. Choose an image that is made for that version.",
            )),
            checked => checked,
        }
    }

    /// Stops a container of a database and waits until its data is on the disk.
    pub(crate) async fn stop_and_remove(&self, name: &str) -> Result<()> {
        match self.host.state(name).await? {
            Some(state) => self.remove(&state).await,
            None => Ok(()),
        }
    }

    /// Compares every database of a server with Docker, and corrects what differs.
    pub async fn repair(&self, server_id: &str) -> Result<Repaired> {
        self.guard_all(server_id).await;
        let found = self.host.list().await?;
        let mut states: HashMap<_, _> =
            found.into_iter().map(|state| (state.name.clone(), state)).collect();
        let services = services::Entity::find()
            .filter(services::Column::ServerId.eq(server_id))
            .filter(services::Column::Kind.eq(ServiceKind::Database))
            .all(self.db.read())
            .await?;
        let services: Vec<_> = services
            .into_iter()
            .map(|service| (states.remove(&service.slug), service.id))
            .collect();
        let results: Vec<_> = stream::iter(services)
            .map(async |(state, id)| {
                let result = self.repair_one(state.as_ref(), &id).await;
                (id, result)
            })
            .buffer_unordered(REPAIR_AT_ONCE)
            .collect()
            .await;
        let mut repaired = Repaired::default();
        for (id, result) in results {
            match result {
                Ok(true) => repaired.repaired.push(id),
                Ok(false) => {}
                Err(error) => repaired.failed.push((id, error)),
            }
        }
        Ok(repaired)
    }

    async fn repair_one(&self, state: Option<&ContainerState>, id: &str) -> Result<bool> {
        let rows = self.rows(id).await?;
        let must_close = state.is_some_and(|state| rows.is_too_open(state));
        let wait = rows.keeps_crashing(state) || (download::failed_lately(id) && !must_close);
        if rows.fits(state) || wait || moving().contains(id) {
            return Ok(false);
        }
        // A new one starts with its job. Of those, only a few run at once.
        let is_new = state.is_none() && rows.volume.marker_id.is_none();
        if is_new && self.is_asked_for(id).await? {
            return Ok(false);
        }
        // Its container is all that holds the data, see `apply_held`.
        if let (Wanted::Gone, Some(state)) = (rows.wanted(), state)
            && !state.running
            && matches!(self.check_old(&rows, state).await, Err(Error::Conflict { .. }))
        {
            return Ok(false);
        }
        // Its own job may be busy with it, and then there is nothing left to do afterwards.
        let _only_one = hold(id).await;
        let rows = self.rows(id).await?;
        let has_moved = self.server_id.as_ref().is_some_and(|here| *here != rows.service.server_id);
        if has_moved || rows.fits(self.host.state(&rows.service.slug).await?.as_ref()) {
            return Ok(false);
        }
        let asked = self.is_asked_for(id).await?;
        self.apply_held(id).await?;
        Ok(!asked)
    }

    /// Whether a job waits to do what somebody asked for, such as for a new database. Whoever is
    /// faster does it, but nothing was broken.
    async fn is_asked_for(&self, id: &str) -> Result<bool> {
        let job = job_rows::Entity::find()
            .filter(job_rows::Column::GroupKey.eq(id))
            .filter(job_rows::Column::Kind.eq(JobKind::Update))
            .filter(job_rows::Column::State.is_in([JobState::Waiting, JobState::Running]));
        Ok(job.one(self.db.read()).await?.is_some())
    }

    /// For everything that talks to a database, such as backups. It does not check whether the
    /// database runs.
    pub async fn open(&self, service_id: &str) -> Result<OpenDatabase> {
        self.open_rows(&self.rows(service_id).await?)
    }

    async fn rows(&self, service_id: &str) -> Result<Rows> {
        let missing = || Error::not_found("database");
        let db = self.db.read();
        let service =
            services::Entity::find_by_id(service_id).one(db).await?.ok_or_else(missing)?;
        let database = databases::Entity::find()
            .filter(databases::Column::ServiceId.eq(service_id))
            .one(db)
            .await?
            .ok_or_else(missing)?;
        let volume = area::volume_in_use(db, &service).await?;
        let certificate = match database.tls {
            true => {
                let row = area::certificate(db, service_id).await?;
                Some(row.with_context(|| format!("the database {service_id} has no certificate"))?)
            }
            false => None,
        };
        let settings = Settings::read(&service)?;
        Ok(Rows { service, database, volume, certificate, settings })
    }

    fn open_rows(&self, rows: &Rows) -> Result<OpenDatabase> {
        let Rows { service, database, volume, certificate, settings: _ } = rows;
        let engine = podnest_integrations::open::<dyn DatabaseEngine>(
            &database.engine,
            ProviderSettings::new(),
        )?;
        let place = password_place(&database.id);
        let password = self.unseal(database.password_sealed.as_ref(), &place)?;
        let tls = certificate
            .as_ref()
            .map(|row| area::open_certificate(&self.secrets, row))
            .transpose()?;
        let spec = area::spec(service, database, &volume.id, password, tls)?;
        Ok(OpenDatabase { engine, spec })
    }

    fn unseal(&self, sealed: Option<&Sealed>, place: &str) -> Result<Secret> {
        let Some(sealed) = sealed else { return Ok(Secret::default()) };
        let plain = self.secrets.open(sealed.as_str(), place)?;
        Ok(Secret::from(String::from_utf8(plain).internal()?))
    }

    fn container(rows: &Rows, open: &OpenDatabase) -> Result<(ContainerSpec, Image)> {
        let mut spec = open.engine.container(&open.spec)?;
        let image = Image::set(&mut spec, &rows.service.id, rows.settings.limits.image.clone());
        // When the server restarts, Docker stops it, and gives it only 10 seconds unless it knows more.
        spec.extras.stop_seconds = Some(GRACE.as_secs().try_into().internal()?);
        spec.labels.extend(BTreeMap::from([
            (SERVICE.to_owned(), rows.service.id.clone()),
            (MADE_FROM.to_owned(), rows.made_from()),
        ]));
        if let Some(public) = rows.database.public_port {
            let server = u16::try_from(public).internal()?;
            let container = match open.spec.tls {
                Some(_) => open.engine.tls_port(),
                None => open.engine.port(),
            };
            spec.ports.push(Port { container, server, ..Port::default() });
            spec.labels.insert(PUBLIC_PORT.to_owned(), server.to_string());
            spec.labels.insert(PUBLIC_TLS.to_owned(), open.spec.tls.is_some().to_string());
        }
        Ok((spec, image))
    }

    /// Makes sure that the right container runs, and waits until the database answers.
    async fn run(&self, rows: &mut Rows, state: Option<ContainerState>) -> Result<()> {
        let open = self.open_rows(rows)?;
        let (spec, image) = Self::container(rows, &open)?;
        let current = state.as_ref().is_some_and(|state| rows.is_current(state));
        if !current {
            // Again, because a new password only counts from here on.
            if let Some(old) = &state
                && let Err(error) = self.check_old(rows, old).await
            {
                return self.keep(rows, old, error).await;
            }
            // Closing comes first and cannot fail because of the new container, such as when its image
            // is missing. The database does not run then, because it would still be open.
            let state = match state {
                Some(state) if rows.is_too_open(&state) => {
                    self.remove(&state).await?;
                    None
                }
                state => state,
            };
            // Two containers must never use the same data, so the old one goes first. Everything
            // that can fail before that is done while it still runs.
            download::image(&self.db, &*self.host, &rows.service.id, &image).await?;
            crate::network::ensure(&self.db, &*self.host, &spec.environment_id).await?;
            place::check_new(&*self.host, &*open.engine, &spec, &rows.volume.id).await?;
            if let Some(marker) = &rows.volume.marker_id {
                volume::check(&*self.host, &spec, &rows.volume.id, marker).await?;
            }
            // Until the container has its port.
            let _claim = self.guard(rows).await?;
            port::check(&*self.host, &spec, state.as_ref()).await?;
            if let Some(state) = &state {
                self.remove(state).await?;
            }
            image.start(&*self.host, &spec).await?;
        } else {
            self.guard(rows).await?;
        }
        let next = self.next(rows, &open)?;
        self.wait(rows, &open, next.as_ref()).await?;
        if rows.volume.marker_id.is_none() {
            rows.volume = volume::mark(&self.db, &*self.host, &spec, &rows.volume).await?;
        }
        if !current {
            image.forget_others(&*self.host, &rows.service.id).await;
        }
        Ok(())
    }

    /// The same with the next password, if there is one.
    fn next(&self, rows: &Rows, open: &OpenDatabase) -> Result<Option<DbSpec>> {
        let Some(next) = &rows.database.next_password_sealed else { return Ok(None) };
        let password = self.unseal(Some(next), &password_place(&rows.database.id))?;
        Ok(Some(DbSpec { password, ..open.spec.clone() }))
    }

    /// Fails if the data would go away together with this container.
    async fn check_old(&self, rows: &Rows, state: &ContainerState) -> Result<()> {
        let engine = podnest_integrations::open::<dyn DatabaseEngine>(
            &rows.database.engine,
            ProviderSettings::new(),
        )?;
        place::check_old(&*self.host, &*engine, &state.id).await
    }

    /// Leaves a container as it is, because its data would be lost without it. It runs, so that a
    /// person can back it up, unless the internet could reach it in a way that nobody wants.
    async fn keep(&self, rows: &Rows, state: &ContainerState, why: Error) -> Result<()> {
        if rows.is_too_open(state) {
            self.host.stop(&state.id, GRACE).await?;
            return Err(Error::conflict(format!(
                "{} It is stopped now, because the internet could still reach it in the old way. \
                 To make the backup, set its public access as it was before.",
                why.public_message()
            )));
        }
        if !state.running {
            self.host.restart(&state.id, GRACE).await?;
            self.wait(rows, &self.open_rows(rows)?, None).await?;
        }
        // It was only stopped, and nothing else was asked for.
        let same = state.labels.get(MADE_FROM) == Some(&rows.made_from());
        if same { Ok(()) } else { Err(why) }
    }

    async fn remove(&self, state: &ContainerState) -> Result<()> {
        if state.running {
            self.host.stop(&state.id, GRACE).await?;
        }
        self.host.remove(&state.id).await
    }

    /// `next` has the next password, if there is one. After an interrupted change, the database may
    /// already know only that one, and some databases need a password to say that they are ready.
    async fn wait(&self, rows: &Rows, open: &OpenDatabase, next: Option<&DbSpec>) -> Result<()> {
        let start = Instant::now();
        // It also counts restarts that were wanted, such as those after a restored backup.
        let mut before = None;
        let ready: Vec<_> = [Some(&open.spec), next]
            .into_iter()
            .flatten()
            .map(|db| open.engine.ready(db))
            .collect();
        loop {
            let state = self.host.state(&open.spec.name).await?;
            let state = state.ok_or_else(|| Error::conflict("The database was removed."))?;
            let before = *before.get_or_insert(state.restarts);
            // It may stop between the two questions, so an error here only means "not yet".
            for ready in ready.iter().filter(|_| state.running) {
                if self.host.exec_with(&state.id, ready).await.is_ok_and(|out| out.exit_code == 0) {
                    return Ok(());
                }
            }
            let why = if state.out_of_memory {
                "It ran out of memory. Give it a higher memory limit."
            } else if state.restarts.saturating_sub(before) >= MOST_CRASHES {
                "It keeps stopping by itself."
            } else if start.elapsed() >= self.patience {
                "It takes too long to answer."
            } else {
                sleep(ASK_EVERY).await;
                continue;
            };
            let lines = self.last_lines(rows).await?;
            return Err(Error::conflict(format!("The database does not start. {why}{lines}")));
        }
    }

    /// The end of the database's log, without its password.
    async fn last_lines(&self, rows: &Rows) -> Result<String> {
        let last = newest_lines(&*self.host, &rows.service.slug, 10).await;
        if last.is_empty() {
            return Ok(String::new());
        }
        let hidden = Hidden::new(area::in_logs(&self.secrets, &rows.service, &rows.database)?);
        let text: Vec<_> = last.iter().map(|line| hidden.hide(&line.text)).collect();
        Ok(format!(" Its last log lines:\n{}", text.join("\n")))
    }

    /// Gives the running database its next password and saves that it has it.
    async fn change_password(&self, rows: &mut Rows) -> Result<()> {
        let mut open = self.open_rows(rows)?;
        let id = rows.database.id.clone();
        let place = password_place(&id);
        let sealed = rows.database.next_password_sealed.clone();
        let next = self.unseal(sealed.as_ref(), &place)?;

        let command = open.engine.set_password(&open.spec, &next);
        let first = self.host.exec_with(&open.spec.name, &command).await?;
        if first.exit_code != 0 {
            // If engine was killed right after this step, the database has the new one already.
            let old = std::mem::replace(&mut open.spec.password, next.clone());
            let command = open.engine.set_password(&open.spec, &next);
            let second = self.host.exec_with(&open.spec.name, &command).await?;
            if second.exit_code != 0 {
                let reason = without(&String::from_utf8_lossy(&first.err), &[&old, &next]);
                return Err(Error::conflict(format!(
                    "The database did not accept the new password: {}",
                    reason.trim()
                )));
            }
        }

        let tx = self.db.begin_write().await?;
        let row = databases::Entity::find_by_id(&id).one(&*tx).await?;
        let row = row.ok_or_else(|| Error::not_found("database"))?;
        // An even newer one may have been asked for meanwhile. It stays for the next `apply`.
        let newer = row.next_password_sealed.filter(|next| Some(next) != sealed.as_ref());
        rows.database = databases::ActiveModel {
            id: Set(id),
            // Both are sealed for the same place. Undo recognises the password by its sealed form.
            password_sealed: Set(sealed),
            next_password_sealed: Set(newer),
            ..Default::default()
        }
        .update(&*tx)
        .await?;
        tx.commit().await
    }
}

/// Replaces secrets in the output of a program.
fn without(text: &str, secrets: &[&Secret]) -> String {
    secrets.iter().filter(|secret| !secret.expose().is_empty()).fold(
        text.to_owned(),
        // Programs that quote a command double the quotes in it.
        |text, secret| {
            text.replace(secret.expose(), "***")
                .replace(&secret.expose().replace('\'', "''"), "***")
        },
    )
}

/// Waits until nobody else works on this database, and keeps `apply` and `repair` away from it until
/// the guard is dropped. For work that may restart the container, such as a restore. Do not call
/// `apply` for the same database meanwhile: it would wait forever.
pub async fn hold(service_id: &str) -> OwnedMutexGuard<()> {
    lock_of(service_id).lock_owned().await
}

/// The databases that are on their way to another server.
fn moving() -> MutexGuard<'static, HashSet<String>> {
    static MOVING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    MOVING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The same as `hold`, for a move. That can take hours, so the repair does not wait for it.
pub(crate) struct Moving {
    id: String,
    _held: OwnedMutexGuard<()>,
}

impl Moving {
    pub async fn new(service_id: &str) -> Self {
        let _held = hold(service_id).await;
        moving().insert(service_id.to_owned());
        Self { id: service_id.to_owned(), _held }
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        moving().remove(&self.id);
    }
}

/// Two changes to one database never overlap, no matter who asks for them.
fn lock_of(service_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    type Locks = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
    static LOCKS: LazyLock<Locks> = LazyLock::new(Locks::default);
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    // Nobody else holds these, so they are not needed anymore.
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(service_id.to_owned()).or_default().clone()
}

/// The output of a command that must work.
async fn run_in(host: &dyn Host, id: &str, command: &[String]) -> Result<()> {
    let out = host.exec(id, command).await?;
    if out.exit_code == 0 {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.err);
    Err(anyhow!("a command in {id} failed with {}: {}", out.exit_code, text.trim()).into())
}
