//! Adding, changing, checking and removing servers.
//!
//! A server without a team is for the whole install, so only the first team manages it.

pub mod cloud;
#[cfg(test)]
mod cloud_tests;
mod credentials;
mod new_key;
#[cfg(test)]
mod tests;

use std::net::IpAddr;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, servers, service_servers, services},
    kinds::{JobState, ServerKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait,
        ActiveValue::Set,
        ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter,
        sea_query::{Expr, ExprTrait, Func},
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use cloud::Order;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        moves::{end_left_on, is_moving, left_on},
        teams::given,
    },
    instance_team, register_action,
};

use credentials::check_fingerprint;
pub use credentials::{Credentials, fingerprint};
pub use new_key::{ChangeServerKey, KeyStep, NextKey, OldKey, SaveKeyStep, Tried};

/// Added or changed, but Podnest has not connected to it since.
pub const WAITING: &str = "waiting";
pub const ONLINE: &str = "online";
/// It did not answer several times in a row.
pub const OFFLINE: &str = "offline";

/// Such a server gets apps, databases and all other services.
pub const RUN: &str = "run";
/// Such a server may build the images of apps that run elsewhere.
pub const BUILD: &str = "build";
const ROLES: [&str; 2] = [RUN, BUILD];
/// The least and the most that a server may have in its settings.
const BUILD_MEMORY_MB: (i64, i64) = (256, 1_048_576);
const BUILD_MINUTES: (i64, i64) = (1, 24 * 60);
const MOST_BUILDS: i64 = 100;

#[derive(Debug, Serialize)]
pub struct ServerRef {
    pub id: String,
}

/// Adds a server that Podnest reaches over SSH. Nothing happens on it before `CheckServer`.
#[derive(Serialize, Deserialize)]
pub struct AddServer {
    id: String,
    /// Empty means that every team can use it.
    pub team_id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: i64,
    /// `root`, or a user who may use `sudo` without a password.
    pub username: String,
    pub roles: Vec<String>,
    pub builds_at_once: i64,
    /// Another server of the same team that Podnest connects through. Empty means directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_id: Option<String>,
    /// Only for one that comes back.
    #[serde(default)]
    build_memory_mb: Option<i64>,
    #[serde(default)]
    build_minutes: Option<i64>,
    credentials: Credentials,
}

impl AddServer {
    /// Without a private key it makes a new one. The person then adds its public key to the
    /// server.
    pub fn new(
        team_id: Option<String>,
        name: impl Into<String>,
        host: impl Into<String>,
        port: i64,
        username: impl Into<String>,
        private_key: Option<Secret>,
    ) -> Result<Self> {
        Ok(Self {
            id: new_id("srv"),
            team_id,
            name: name.into(),
            host: host.into(),
            port,
            username: username.into(),
            roles: ROLES.map(str::to_owned).to_vec(),
            builds_at_once: 1,
            via_id: None,
            build_memory_mb: None,
            build_minutes: None,
            credentials: match private_key {
                Some(key) => Credentials::from_private_key(&key)?,
                None => Credentials::generate()?,
            },
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// `None` only for a deleted one that never got an address from its cloud.
    fn host(&self) -> Result<Option<String>> {
        if self.host.is_empty() && self.credentials.rented.is_some() {
            return Ok(None);
        }
        check_host(&self.host).map(Some)
    }
}

register_action!(AddServer);

#[async_trait]
impl Action for AddServer {
    const NAME: &'static str = "servers.create";
    const PERMISSION: &'static str = "servers.create";
    /// From then on Podnest sends apps and their secrets there.
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, self.team_id.clone(), &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (host, port) = (self.host()?, check_port(self.port)?);
        if let Some(via_id) = &self.via_id {
            check_via(tx, via_id, &self.team_id, &self.id).await?;
        }
        if let Some(host) = &host {
            check_free(tx, host, port, self.via_id.as_deref(), None).await?;
        }
        check_roles(&self.roles)?;
        check_builds(self.builds_at_once)?;
        Ok(Change {
            after: json!({
                "name": clean_name(&self.name)?,
                "host": host,
                "port": port,
                "username": check_username(&self.username)?,
                "roles": self.roles,
                "builds_at_once": self.builds_at_once,
                "for_every_team": self.team_id.is_none(),
                "via_id": self.via_id,
            }),
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        servers::Entity::insert(servers::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            name: Set(clean_name(&self.name)?),
            kind: Set(ServerKind::Ssh),
            host: Set(self.host()?),
            port: Set(Some(self.port)),
            username: Set(Some(self.username.clone())),
            key_sealed: Set(Some(self.credentials.seal(&cx.secrets, &self.id)?)),
            roles: Set(Json(json!(self.roles))),
            builds_at_once: Set(self.builds_at_once),
            build_memory_mb: Set(self.build_memory_mb),
            build_minutes: Set(self.build_minutes),
            status: Set(WAITING.to_owned()),
            via_id: Set(self.via_id.clone()),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let undo = Undo::Run {
            action: DeleteServer::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&find(tx, &self.id).await?),
        };
        Ok((ServerRef { id: self.id.clone() }, undo))
    }
}

/// Changes only the fields that are given.
#[derive(Default, Serialize, Deserialize)]
pub struct UpdateServer {
    pub id: String,
    pub name: Option<String>,
    /// Another address counts as another machine, so its key is asked for again.
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub roles: Option<Vec<String>>,
    pub builds_at_once: Option<i64>,
    /// As in `AddServer`. An empty text means directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_id: Option<String>,
    /// `Some(None)` goes back to half of the server's memory.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub build_memory_mb: Option<Option<i64>>,
    /// `Some(None)` goes back to an hour.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub build_minutes: Option<Option<i64>>,
}

register_action!(UpdateServer);

impl UpdateServer {
    /// Each given field as it is now and as it will be.
    async fn compare(&self, tx: &WriteTx, server: &servers::Model) -> Result<(Value, Value)> {
        let moves = self.host.is_some()
            || self.port.is_some()
            || self.username.is_some()
            || self.via_id.is_some();
        if moves && server.kind == ServerKind::Local {
            return Err(Error::invalid(
                "host",
                "This is the server Podnest runs on, so it has no address to change.",
            ));
        }
        let (mut before, mut after) = (json!({}), json!({}));
        let mut set = |name: &str, old: Value, new: Value| {
            before[name] = old;
            after[name] = new;
        };
        if let Some(name) = &self.name {
            set("name", json!(server.name), json!(clean_name(name)?));
        }
        if let Some(host) = &self.host {
            set("host", json!(server.host), json!(check_host(host)?));
        }
        if let Some(port) = self.port {
            set("port", json!(server.port), json!(check_port(port)?));
        }
        if let Some(username) = &self.username {
            set("username", json!(server.username), json!(check_username(username)?));
        }
        if let Some(roles) = &self.roles {
            check_roles(roles)?;
            set("roles", server.roles.0.clone(), json!(roles));
        }
        if let Some(count) = self.builds_at_once {
            set("builds_at_once", json!(server.builds_at_once), json!(check_builds(count)?));
        }
        let mut via_id = server.via_id.as_deref();
        if let Some(new) = self.via_id.as_deref() {
            set("via_id", json!(via_id.unwrap_or_default()), json!(new));
            via_id = Some(new).filter(|id| !id.is_empty());
            if let Some(via_id) = via_id {
                check_via(tx, via_id, &server.team_id, &self.id).await?;
            }
        }
        if let Some(memory) = self.build_memory_mb {
            check_limit("build_memory_mb", memory, BUILD_MEMORY_MB)?;
            set("build_memory_mb", json!(server.build_memory_mb), json!(memory));
        }
        if let Some(minutes) = self.build_minutes {
            check_limit("build_minutes", minutes, BUILD_MINUTES)?;
            set("build_minutes", json!(server.build_minutes), json!(minutes));
        }
        // A server that is still being ordered has no address yet.
        let host = self.host.as_deref().map(check_host).transpose()?.or(server.host.clone());
        if let (true, Some(host), Some(port)) = (moves, host, server.port) {
            let port = self.port.unwrap_or(port);
            check_free(tx, &host, port, via_id, Some(&self.id)).await?;
        }
        Ok((before, after))
    }
}

#[async_trait]
impl Action for UpdateServer {
    const NAME: &'static str = "servers.update";
    const PERMISSION: &'static str = "servers.update";
    /// With a wrong address, Podnest loses sight of everything that runs there.
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (before, after) = self.compare(tx, &find(tx, &self.id).await?).await?;
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find(tx, &self.id).await?;
        let (mut before, after) = self.compare(tx, &server).await?;
        let changed = |name: &str| before.get(name) != after.get(name);
        let moved = changed("host");
        let reconnect = moved || changed("port") || changed("username") || changed("via_id");

        let mut row = server.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        if let Some(host) = &self.host {
            row.host = Set(Some(check_host(host)?));
        }
        if let Some(port) = self.port {
            row.port = Set(Some(port));
        }
        if let Some(username) = &self.username {
            row.username = Set(Some(username.clone()));
        }
        if let Some(roles) = &self.roles {
            row.roles = Set(Json(json!(roles)));
        }
        if let Some(count) = self.builds_at_once {
            row.builds_at_once = Set(count);
        }
        if let Some(via_id) = &self.via_id {
            // The server must still show the key it had, so another machine is noticed.
            row.via_id = Set(Some(via_id.clone()).filter(|id| !id.is_empty()));
        }
        if let Some(memory) = self.build_memory_mb {
            row.build_memory_mb = Set(memory);
        }
        if let Some(minutes) = self.build_minutes {
            row.build_minutes = Set(minutes);
        }
        if moved {
            let credentials = Credentials::open(&cx.secrets, &server)?;
            row.key_sealed = Set(Some(credentials.forget_host().seal(&cx.secrets, &self.id)?));
        }
        if reconnect {
            row.status = Set(WAITING.to_owned());
        }
        if row.is_changed() {
            row.update(&**tx).await?;
        }
        before["id"] = json!(self.id);
        let undo = Undo::Run { action: Self::NAME, args: before, expects: after };
        Ok((ServerRef { id: self.id.clone() }, undo))
    }
}

/// Forgets a server. Nothing on it is touched.
#[derive(Serialize, Deserialize)]
pub struct DeleteServer {
    pub id: String,
}

register_action!(DeleteServer);

#[async_trait]
impl Action for DeleteServer {
    const NAME: &'static str = "servers.delete";
    const PERMISSION: &'static str = "servers.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find_remote(tx, &self.id).await?;
        if server.host.is_none() && is_checked(tx, &self.id).await? {
            // Otherwise the server would be paid for, and nobody would know of it.
            return Err(Error::conflict("This server is being ordered. Wait until that ended."));
        }
        if is_going(tx, &self.id).await? {
            return Err(Error::conflict("This server is being given back to its cloud."));
        }
        let behind = behind(tx, &self.id).await?;
        if !behind.is_empty() {
            return Err(Error::conflict(format!(
                "Podnest reaches {} through this server. Change that in their settings, or remove \
                 them first.",
                behind.join(", ")
            )));
        }
        // Those in the bin count too, because they can still come back.
        let main = services::Entity::find()
            .filter(services::Column::ServerId.eq(&self.id))
            .count(&**tx)
            .await?;
        let copies = service_servers::Entity::find()
            .filter(service_servers::Column::ServerId.eq(&self.id))
            .count(&**tx)
            .await?;
        let left = left_on(&**tx, &self.id).await?;
        // One that is gone for good never lets `engine` clean it up.
        let is_away = [WAITING, OFFLINE].contains(&&*server.status);
        if !left.is_empty() && !is_away {
            return Err(Error::conflict(
                "What moved away is still here, for a day if nobody chose otherwise. Delete the \
                 server after that.",
            ));
        }
        for service_id in &left {
            if is_moving(&**tx, service_id).await? {
                return Err(Error::conflict("An app is moving right now. Wait until that ended."));
            }
        }
        let services = match std::cmp::max(main, copies) {
            0 => {
                let mut warnings = vec![
                    "Nothing on the server is touched. If you rent it, you still pay.".to_owned(),
                ];
                if !left.is_empty() {
                    warnings.push(
                        "Podnest cannot reach it. What moved away from it is not removed there, and \
                         if the server still runs, old versions of apps may run on."
                            .to_owned(),
                    );
                }
                return Ok(Change { before: describe(&server), warnings, ..Default::default() });
            }
            1 => "1 service".to_owned(),
            count => format!("{count} services"),
        };
        Err(Error::conflict(format!(
            "{services} still belong to this server, counting the bin. Move or delete them first."
        )))
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let mut credentials = Credentials::open(&cx.secrets, &server)?;
        if let Some(rented) = &mut credentials.rented
            && rented.order == Order::Waiting
        {
            // Bringing it back must not buy anything.
            rented.order = Order::Dropped;
        }
        let roles = serde_json::from_value(server.roles.0.clone()).unwrap_or_default();
        let back = RestoreServer(AddServer {
            id: server.id.clone(),
            team_id: server.team_id.clone(),
            name: server.name.clone(),
            host: server.host.clone().unwrap_or_default(),
            port: server.port.unwrap_or_default(),
            username: server.username.clone().unwrap_or_default(),
            roles,
            builds_at_once: server.builds_at_once,
            via_id: server.via_id.clone(),
            build_memory_mb: server.build_memory_mb,
            build_minutes: server.build_minutes,
            credentials,
        });
        end_left_on(tx, &self.id).await?;
        servers::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let undo = Undo::Run {
            action: RestoreServer::NAME,
            args: serde_json::to_value(back).map_err(anyhow::Error::from)?,
            expects: Value::Null,
        };
        Ok((ServerRef { id: self.id.clone() }, undo))
    }
}

/// Brings a deleted server back, with its key.
#[derive(Serialize, Deserialize)]
pub struct RestoreServer(AddServer);

register_action!(RestoreServer);

#[async_trait]
impl Action for RestoreServer {
    const NAME: &'static str = "servers.restore";
    const PERMISSION: &'static str = "servers.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// The `group_key` of the jobs that check a server.
pub fn check_group(server_id: &str) -> String {
    format!("check:{server_id}")
}

/// Whether `engine` works on this server right now.
async fn is_checked(tx: &WriteTx, server_id: &str) -> Result<bool> {
    let running = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(check_group(server_id)))
        .filter(jobs::Column::State.eq(JobState::Running));
    Ok(running.count(&**tx).await? > 0)
}

/// Whether a rented server waits to be given back to its cloud.
async fn is_going(tx: &WriteTx, server_id: &str) -> Result<bool> {
    given_back(tx, server_id, &[JobState::Waiting]).await
}

async fn given_back(tx: &WriteTx, server_id: &str, states: &[JobState]) -> Result<bool> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(check_group(server_id)))
        .filter(jobs::Column::State.is_in(states.iter().copied()));
    let jobs = jobs.all(&**tx).await?;
    Ok(jobs.iter().any(|job| job.payload.0["handler"] == cloud::REMOVE))
}

/// The work of `handler` for one server. A newer one replaces one that has not started, but
/// nothing replaces giving the server back, or it would be paid for on and on.
///
/// `engine` also calls it by itself, for a server that an older Podnest made ready.
pub async fn enqueue_check(cx: &Cx, tx: &WriteTx, server_id: &str, handler: &str) -> Result<()> {
    if is_going(tx, server_id).await? {
        return Ok(());
    }
    let group = check_group(server_id);
    queue::cancel_waiting(tx, &group).await?;
    let job = NewJob {
        kind: JobKind::Check,
        payload: json!({ "handler": handler, "server_id": server_id }),
        server_id: server_id.to_owned(),
        group_key: Some(group),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Connects to a server and makes it ready: installs Docker if it is missing, and starts the part
/// that receives its visitors. Doing it again is fine.
#[derive(Serialize, Deserialize)]
pub struct CheckServer {
    pub id: String,
}

register_action!(CheckServer);

#[async_trait]
impl Action for CheckServer {
    const NAME: &'static str = "servers.check";
    const PERMISSION: &'static str = "servers.update";
    /// It may install programs on the server.
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find(tx, &self.id).await?;
        if is_going(tx, &self.id).await? {
            return Err(Error::conflict("This server is being given back to its cloud."));
        }
        Ok(Change { after: json!({ "checked": server.name }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        enqueue_check(cx, tx, &self.id, Self::NAME).await?;
        let reason = "A check changes nothing that could be taken back.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Remembers which machine a server is, the first time `engine` connects to it.
#[derive(Serialize, Deserialize)]
pub struct SaveHostKey {
    pub id: String,
    pub host_key: String,
}

register_action!(SaveHostKey);

#[async_trait]
impl Action for SaveHostKey {
    const NAME: &'static str = "servers.save_host_key";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        find_remote(tx, &self.id).await?;
        let after = json!({ "fingerprint": fingerprint(&self.host_key)? });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let credentials = Credentials::open(&cx.secrets, &server)?;
        if credentials.host_key.is_some() {
            return Err(Error::conflict("This server is already known by another key."));
        }
        let shown = fingerprint(&self.host_key)?;
        if let Some(confirmed) = credentials.confirmed.as_ref().filter(|one| **one != shown) {
            return Err(Error::conflict(format!(
                "The server shows the key {shown}, but you confirmed {confirmed}. Podnest did not \
                 sign in."
            )));
        }
        let credentials =
            Credentials { host_key: Some(self.host_key.clone()), confirmed: None, ..credentials };
        let mut row = server.into_active_model();
        row.key_sealed = Set(Some(credentials.seal(&cx.secrets, &self.id)?));
        row.update(&**tx).await?;
        let reason = "To accept another machine at this address, trust its new key.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Accepts one new key at the next check. For a server that was installed again.
#[derive(Serialize, Deserialize)]
pub struct TrustNewKey {
    pub id: String,
    /// Of the new key, as `ssh-keygen -l` shows it on the server. Every other key stays refused.
    pub fingerprint: String,
}

register_action!(TrustNewKey);

#[async_trait]
impl Action for TrustNewKey {
    const NAME: &'static str = "servers.trust_new_key";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find_remote(tx, &self.id).await?;
        Ok(Change {
            after: json!({ "host": server.host, "fingerprint": check_fingerprint(&self.fingerprint)? }),
            warnings: vec![
                "Only do this if you installed the server again. Otherwise another machine may be \
                 pretending to be it."
                    .to_owned(),
            ],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let credentials = Credentials {
            confirmed: Some(check_fingerprint(&self.fingerprint)?),
            ..Credentials::open(&cx.secrets, &server)?.forget_host()
        };
        let mut row = server.into_active_model();
        row.key_sealed = Set(Some(credentials.seal(&cx.secrets, &self.id)?));
        row.status = Set(WAITING.to_owned());
        row.update(&**tx).await?;
        let reason = "The old key belongs to a machine that no longer exists.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<servers::Model> {
    let server = servers::Entity::find_by_id(id).one(&**tx).await?;
    server.ok_or_else(|| Error::not_found("server"))
}

async fn find_remote(tx: &WriteTx, id: &str) -> Result<servers::Model> {
    let server = find(tx, id).await?;
    if server.kind == ServerKind::Local {
        return Err(Error::conflict("This is the server Podnest runs on."));
    }
    Ok(server)
}

async fn target_of(tx: &WriteTx, id: &str) -> Result<Target> {
    let server = find(tx, id).await?;
    target(tx, server.team_id, id).await
}

async fn target(tx: &WriteTx, team_id: Option<String>, id: &str) -> Result<Target> {
    let team_id = match team_id {
        Some(team_id) => team_id,
        None => instance_team(&**tx).await?,
    };
    Ok(Target {
        team_id,
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(id.to_owned()),
    })
}

fn describe(server: &servers::Model) -> Value {
    json!({ "name": server.name, "host": server.host, "username": server.username })
}

/// The names of the servers that Podnest reaches through this one.
async fn behind(tx: &WriteTx, id: &str) -> Result<Vec<String>> {
    let rows = servers::Entity::find().filter(servers::Column::ViaId.eq(id));
    Ok(rows.all(&**tx).await?.into_iter().map(|row| row.name).collect())
}

/// Whether the server `id` of this team may be reached through `via_id`. Only through one of the
/// same team: whoever gets through it also gets into its network.
async fn check_via(tx: &WriteTx, via_id: &str, team_id: &Option<String>, id: &str) -> Result<()> {
    let no = |message: &str| Err(Error::invalid("via_id", message));
    let via = servers::Entity::find_by_id(via_id).one(&**tx).await?;
    let Some(via) = via.filter(|via| via.team_id == *team_id && via.id != id) else {
        return no("Choose another server of the same team.");
    };
    if via.kind == ServerKind::Local {
        return no("Podnest runs on this server, so it connects from there anyway.");
    }
    // Also while it happens, or the cloud deletes it and Podnest keeps it in the list.
    if given_back(tx, via_id, &[JobState::Waiting, JobState::Running]).await? {
        return no("This server is being given back to its cloud.");
    }
    // One in between is enough, and a circle would never end.
    if via.via_id.is_some() {
        return no("Podnest reaches this one through another server too. Choose one that it \
                   reaches directly.");
    }
    if !behind(tx, id).await?.is_empty() {
        return no(
            "Podnest reaches other servers through this one, so it needs a direct way here.",
        );
    }
    Ok(())
}

/// Two entries for one machine would fight over its ports. Behind another server, the same private
/// address is another machine.
async fn check_free(
    tx: &WriteTx,
    host: &str,
    port: i64,
    via_id: Option<&str>,
    except: Option<&str>,
) -> Result<()> {
    if via_id.is_some() && is_own(host) {
        let message = "This is the server in between itself. Use the address that the other \
                       server has for it, such as 10.0.0.2.";
        return Err(Error::invalid("host", message));
    }
    let same = servers::Entity::find()
        .filter(Expr::expr(Func::lower(Expr::col(servers::Column::Host))).eq(host.to_lowercase()))
        .filter(servers::Column::Port.eq(port))
        .filter(match via_id {
            Some(via_id) => servers::Column::ViaId.eq(via_id),
            None => servers::Column::ViaId.is_null(),
        })
        .filter(servers::Column::Id.ne(except.unwrap_or_default()))
        .count(&**tx)
        .await?;
    if same > 0 {
        return Err(Error::conflict("A server with this address was already added."));
    }
    Ok(())
}

/// Whether every machine reaches itself with this address.
fn is_own(host: &str) -> bool {
    let name = host.to_ascii_lowercase();
    host.parse::<IpAddr>().map_or_else(
        |_| name == "localhost" || name.ends_with(".localhost"),
        |ip| ip.to_canonical().is_loopback() || ip.to_canonical().is_unspecified(),
    )
}

fn check_host(host: &str) -> Result<String> {
    let host = host.trim();
    let label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if host.parse::<IpAddr>().is_ok() || host.len() <= 253 && host.split('.').all(label) {
        return Ok(host.to_owned());
    }
    Err(Error::invalid("host", "Use an IP address or a name such as server.example.com."))
}

fn check_port(port: i64) -> Result<i64> {
    if (1..=65535).contains(&port) {
        return Ok(port);
    }
    Err(Error::invalid("port", "The port must be between 1 and 65535. SSH usually uses 22."))
}

fn check_username(name: &str) -> Result<&str> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if !name.is_empty()
        && name.len() <= 32
        && !name.starts_with(['-', '.'])
        && name.chars().all(plain)
    {
        return Ok(name);
    }
    Err(Error::invalid("username", "This is not the name of a user, such as root or ubuntu."))
}

pub fn has_role(server: &servers::Model, role: &str) -> bool {
    server.roles.0.as_array().is_some_and(|roles| roles.iter().any(|one| one == role))
}

/// The server for a new service of a team, or for one that moves there.
pub(crate) fn check_place(server: Option<servers::Model>, team_id: &str) -> Result<servers::Model> {
    let server = server
        .filter(|server| server.team_id.as_ref().is_none_or(|team| *team == team_id))
        .ok_or_else(|| Error::not_found("server"))?;
    if !has_role(&server, RUN) {
        return Err(Error::conflict(format!(
            "{} only builds apps, and does not run any. Choose another server.",
            server.name
        )));
    }
    Ok(server)
}

fn check_roles(roles: &[String]) -> Result<()> {
    if !roles.is_empty() && roles.iter().all(|role| ROLES.contains(&role.as_str())) {
        return Ok(());
    }
    Err(Error::invalid("roles", "Choose \"run\", \"build\" or both."))
}

fn check_limit(field: &str, value: Option<i64>, (least, most): (i64, i64)) -> Result<()> {
    if value.is_none_or(|value| (least..=most).contains(&value)) {
        return Ok(());
    }
    Err(Error::invalid(field, format!("It must be between {least} and {most}, or empty.")))
}

fn check_builds(count: i64) -> Result<i64> {
    if (1..=MOST_BUILDS).contains(&count) {
        return Ok(count);
    }
    Err(Error::invalid("builds_at_once", "Between 1 and 100 builds can run at once."))
}
