//! All servers: the one Podnest runs on, and others over SSH.
//!
//! `Servers` hands out the `Host` and the `Caddy` of a server by its ID, so the rest of `engine`
//! does the same work on every server.

mod answers;
mod door;
mod gate;
mod host;
mod link;
mod new_key;
pub(crate) mod processor;
mod rent;
mod set_up;
mod work;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, anyhow};
use async_trait::async_trait;
use futures_util::future::join_all;
use podnest_actions::{
    Action, Actor, Cx,
    areas::servers::{
        CheckServer, Credentials, OFFLINE, ONLINE, SaveHostKey, WAITING, enqueue_check,
    },
    run,
};
use podnest_core::{Config, Error, Result};
use podnest_db::{
    entities::servers,
    kinds::ServerKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use tokio::time::timeout;

pub use host::SshHost;
pub use link::{Login, first_contact};
pub(crate) use link::{Shell, quote};
#[doc(hidden)]
pub(crate) use set_up::IMAGE as CADDY_IMAGE;
pub use set_up::Places;

use crate::{host::Host, monitoring::Hosts, routes::Caddy};

/// How often to call `Servers::look`.
pub const LOOK_EVERY: Duration = Duration::from_secs(30);
/// One slow answer is no reason to wake anybody at night.
const MISSES: u32 = 3;
const MISSING_FOR_MS: i64 = 60_000;
/// Longer than everything that `SshHost` gives up on by itself.
const LONGEST_LOOK: Duration = Duration::from_secs(60);
/// `last_seen_at` is not worth writing more often than this.
const SEEN_EVERY_MS: i64 = 5 * 60_000;
/// When to try again if a server could not be given what is new.
const REFRESH_AGAIN_MS: i64 = 60 * 60_000;
/// The server has everything, so there is nothing to try again.
const NEVER: i64 = i64::MAX;

/// Every server of the install.
pub struct Servers {
    cx: Cx,
    config: Config,
    local: Arc<dyn Host>,
    local_caddy: Caddy,
    places: Places,
    /// Connections that are kept, by the server's ID.
    open: Mutex<HashMap<String, Arc<SshHost>>>,
    misses: Mutex<HashMap<String, Missing>>,
    /// When a server gets its next check by itself: `NEVER` once a check has worked.
    next_check: Mutex<HashMap<String, i64>>,
    /// The image of Podnest's own Caddy when a check last worked, by the server's ID.
    fronts: Mutex<HashMap<String, String>>,
}

#[derive(Clone, Copy)]
struct Missing {
    times: u32,
    since_ms: i64,
}

#[async_trait]
impl Hosts for Servers {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        Self::host(self, server_id).await
    }
}

impl Servers {
    pub fn new(cx: Cx, config: Config, local: Arc<dyn Host>, local_caddy: Caddy) -> Self {
        Self {
            cx,
            config,
            local,
            local_caddy,
            places: Places::default(),
            open: Mutex::default(),
            misses: Mutex::default(),
            next_check: Mutex::default(),
            fronts: Mutex::default(),
        }
    }

    #[doc(hidden)]
    pub fn with_places(self, places: Places) -> Self {
        Self { places, ..self }
    }

    /// Docker on a server. It does not connect yet.
    pub async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        Ok(match self.remote(&self.row(server_id).await?).await? {
            Some(host) => host,
            None => self.local.clone(),
        })
    }

    /// The Caddy that receives the visitors of a server.
    pub async fn caddy(&self, server_id: &str) -> Result<Caddy> {
        Ok(match self.remote(&self.row(server_id).await?).await? {
            Some(host) => host.caddy(),
            None => self.local_caddy.clone(),
        })
    }

    /// Lets the Caddy of another server ask `web` who may open these apps. Podnest's own Caddy
    /// reaches `web` by itself.
    pub async fn let_ask(&self, server_id: &str, gated: HashSet<String>) -> Result<()> {
        if let Some(host) = self.remote(&self.row(server_id).await?).await? {
            host.let_ask(gated);
        }
        Ok(())
    }

    /// Where the Caddy of another server answers for copies of apps.
    pub(crate) fn front(&self, host: &str) -> String {
        self.places.front(host)
    }

    /// The SSH side of a server, for what Docker cannot do. `None` for the server Podnest runs on.
    pub(crate) async fn ssh(&self, server_id: &str) -> Result<Option<Arc<SshHost>>> {
        self.remote(&self.row(server_id).await?).await
    }

    /// After an update of Podnest, a server gets what is new for it, such as firewall rules. So does
    /// one that did not answer for a moment: it may have restarted, and without systemd its rules
    /// are gone then. If the job fails, the server shows why, and the next one comes in an hour.
    ///
    /// `front` is the image of Podnest's own Caddy. That one is replaced only after a person's yes,
    /// because it interrupts visitors, and the other servers follow it.
    async fn refresh(&self, row: &servers::Model, front: Option<&str>) -> Result<()> {
        let now = self.cx.clock.now_ms();
        let next = lock(&self.next_check)?.get(&row.id).copied();
        let has = lock(&self.fronts)?.get(&row.id).cloned();
        let new_front =
            next == Some(NEVER) && front.is_some_and(|front| has.as_deref() != Some(front));
        if row.kind == ServerKind::Local || !new_front && next.is_some_and(|next| now < next) {
            return Ok(());
        }
        let tx = self.cx.db.begin_write().await?;
        enqueue_check(&self.cx, &tx, &row.id, CheckServer::NAME).await?;
        // Before the job can start, or this would replace its `NEVER`.
        lock(&self.next_check)?.insert(row.id.clone(), now + REFRESH_AGAIN_MS);
        if let Err(error) = tx.commit().await {
            lock(&self.next_check)?.remove(&row.id);
            return Err(error);
        }
        Ok(())
    }

    /// What Podnest's own Caddy was made from. `None` if nobody can tell right now.
    async fn front_image(&self) -> Option<String> {
        self.local_caddy.image().await.unwrap_or_else(|error| {
            tracing::warn!("the image of Podnest's own Caddy is not known: {error}");
            None
        })
    }

    async fn row(&self, server_id: &str) -> Result<servers::Model> {
        let row = servers::Entity::find_by_id(server_id).one(self.cx.db.read()).await?;
        row.ok_or_else(|| Error::not_found("server"))
    }

    /// `None` for the server Podnest runs on.
    async fn remote(&self, row: &servers::Model) -> Result<Option<Arc<SshHost>>> {
        if row.kind == ServerKind::Local {
            return Ok(None);
        }
        let credentials = Credentials::open(&self.cx.secrets, row)?;
        let login = self.login(row, &credentials).await?.ok_or_else(|| {
            Error::conflict(format!(
                "Podnest has not connected to the server {} yet. Check it first.",
                row.name
            ))
        })?;
        let mut open = lock(&self.open)?;
        if let Some(host) = open.get(&row.id).filter(|host| *host.login() == login) {
            return Ok(Some(host.clone()));
        }
        // New, or its address or key was changed.
        let host = Arc::new(SshHost::with_places(login, &self.config, self.places.clone())?);
        open.insert(row.id.clone(), host.clone());
        Ok(Some(host))
    }

    /// `None` while the server's own key is not known.
    async fn login(
        &self,
        row: &servers::Model,
        credentials: &Credentials,
    ) -> Result<Option<Login>> {
        let Some(mut login) = login(row, credentials)? else { return Ok(None) };
        login.via = self.via(row).await?.map(Box::new);
        Ok(Some(login))
    }

    /// The server that this one is reached through.
    async fn via(&self, row: &servers::Model) -> Result<Option<Login>> {
        let Some(via_id) = &row.via_id else { return Ok(None) };
        let via = self.row(via_id).await?;
        let login = login(&via, &Credentials::open(&self.cx.secrets, &via)?)?;
        Ok(Some(login.ok_or_else(|| {
            Error::conflict(format!(
                "Podnest reaches {} through the server {}, and has not connected to that one yet. \
                 Check it first.",
                row.name, via.name
            ))
        })?))
    }

    /// Connects to a server and makes it ready for apps. This is what the job of
    /// `servers.check` does. The error is for the person who asked for it.
    pub async fn check(&self, server_id: &str) -> Result<()> {
        let mut row = self.row(server_id).await?;
        if row.kind == ServerKind::Local {
            self.local.disk().await?;
            return self.save(&row, ONLINE).await;
        }
        if row.host.is_none() {
            self.rent(server_id).await?;
            row = self.row(server_id).await?;
        }
        let credentials = Credentials::open(&self.cx.secrets, &row)?;
        if credentials.host_key.is_none() {
            let host_key = self.contact(&row, credentials.rented.is_some()).await?;
            let save = SaveHostKey { id: row.id.clone(), host_key };
            run(&self.cx, &Actor::system("engine"), save).await?;
            let now = self.row(server_id).await?;
            if address(&now)? != address(&row)? || now.via_id != row.via_id {
                return Err(Error::conflict("The server was changed meanwhile. Check it again."));
            }
            row = now;
        }
        row = self.change_key(row).await?;
        let host = self.remote(&row).await?.context("an SSH server")?;
        let front = self.front_image().await;
        host.set_up(front.as_deref()).await?;
        if let Some(front) = front {
            lock(&self.fronts)?.insert(row.id.clone(), front);
        }
        lock(&self.next_check)?.insert(row.id.clone(), NEVER);
        host.disk().await?;
        lock(&self.misses)?.remove(server_id);
        self.save(&row, ONLINE).await?;
        // Last, because an old key that stays is no reason to do without the server.
        self.remove_old_keys(&row).await
    }

    /// Looks at every server and saves whether it answers. Call it every `LOOK_EVERY`, and not
    /// twice at once. Whoever wants to know about a lost server reads `servers.status`.
    pub async fn look(&self) -> Result<()> {
        let rows = servers::Entity::find().all(self.cx.db.read()).await?;
        let exists = |id: &String| rows.iter().any(|row| row.id == *id);
        lock(&self.open)?.retain(|id, _| exists(id));
        lock(&self.misses)?.retain(|id, _| exists(id));
        lock(&self.next_check)?.retain(|id, _| exists(id));
        lock(&self.fronts)?.retain(|id, _| exists(id));
        let others = rows.iter().any(|row| row.kind != ServerKind::Local);
        let front = if others { self.front_image().await } else { None };

        // Until a person had it checked, nobody expects an answer.
        let known = rows.iter().filter(|row| row.status != WAITING);
        let looks = known.map(async |row| {
            let answer = async {
                match self.remote(row).await? {
                    Some(host) => host.disk().await,
                    None => self.local.disk().await,
                }
            };
            let answer = timeout(LONGEST_LOOK, answer).await;
            (row, answer.unwrap_or_else(|_| Err(anyhow!("it takes too long to answer").into())))
        });
        for (row, answer) in join_all(looks).await {
            let status = match answer {
                Ok(_) => {
                    lock(&self.misses)?.remove(&row.id);
                    if let Err(error) = self.refresh(row, front.as_deref()).await {
                        tracing::error!("the server {} waits for its check: {error}", row.name);
                    }
                    ONLINE
                }
                Err(error) => {
                    tracing::warn!("the server {} does not answer: {error}", row.name);
                    lock(&self.next_check)?.remove(&row.id);
                    if !self.is_lost(&row.id)? {
                        continue;
                    }
                    OFFLINE
                }
            };
            self.save(row, status).await?;
        }
        Ok(())
    }

    /// Counts one more miss.
    fn is_lost(&self, server_id: &str) -> Result<bool> {
        let now = self.cx.clock.now_ms();
        let mut misses = lock(&self.misses)?;
        let first = Missing { times: 0, since_ms: now };
        let missing = misses.entry(server_id.to_owned()).or_insert(first);
        missing.times += 1;
        Ok(missing.times >= MISSES && now - missing.since_ms >= MISSING_FOR_MS)
    }

    /// `row` is what the server looked like before. If a person changed it since, their change
    /// stays.
    async fn save(&self, row: &servers::Model, status: &str) -> Result<()> {
        let now = self.cx.clock.now_ms();
        let seen = row.last_seen_at.is_some_and(|at| now - at < SEEN_EVERY_MS);
        if row.status == status && (seen || status == OFFLINE) {
            return Ok(());
        }
        let last_seen_at = if status == ONLINE { Some(now) } else { row.last_seen_at };
        let tx = self.cx.db.begin_write().await?;
        servers::Entity::update_many()
            .col_expr(servers::Column::Status, Expr::value(status))
            .col_expr(servers::Column::LastSeenAt, Expr::value(last_seen_at))
            .filter(servers::Column::Id.eq(&row.id))
            .filter(servers::Column::Status.eq(&row.status))
            .filter(match &row.key_sealed {
                Some(key) => servers::Column::KeySealed.eq(key.clone()),
                None => servers::Column::KeySealed.is_null(),
            })
            .exec(&*tx)
            .await?;
        tx.commit().await?;
        if row.status != status {
            tracing::info!("the server {} is now {status}", row.name);
        }
        Ok(())
    }
}

/// Without the server in between. `None` while the server's own key is not known.
fn login(row: &servers::Model, credentials: &Credentials) -> Result<Option<Login>> {
    let Some(host_key) = credentials.host_key.clone() else { return Ok(None) };
    let (host, port) = address(row)?;
    Ok(Some(Login {
        host: host.to_owned(),
        port,
        user: row.username.clone().context("a server without a user")?,
        private_key: credentials.private_key.clone(),
        host_key,
        via: None,
    }))
}

fn address(row: &servers::Model) -> Result<(&str, u16)> {
    let host = row.host.as_deref().context("a server without an address")?;
    let port = row.port.and_then(|port| port.try_into().ok()).context("a server without a port")?;
    Ok((host, port))
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex.lock().map_err(|_| anyhow!("a lock is broken by an earlier crash").into())
}
