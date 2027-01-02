//! Servers, and what runs on them.

mod cloud;
mod heaviest;
mod tunnel;

use std::collections::{BTreeSet, HashMap, HashSet};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::servers::{
        AddServer, ChangeServerKey, CheckServer, Credentials, DeleteServer, ServerRef, TrustNewKey,
        UpdateServer, check_group, fingerprint,
    },
    areas::teams::given,
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{jobs, servers, usage_samples},
    kinds::{JobState, ServerKind},
    sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::services::usage_history::{self, Of, Since, UsageHistory};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, Places, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    cloud::add_to(tunnel::add_to(Routes::new()))
        .read(routes!(list))
        .read(routes!(read))
        .read(routes!(usage))
        .read(routes!(usage_history))
        .read(routes!(heaviest::heaviest))
        .change::<AddServer>(routes!(create))
        .change::<UpdateServer>(routes!(change))
        .change::<DeleteServer>(routes!(delete))
        .change::<CheckServer>(routes!(check))
        .change::<TrustNewKey>(routes!(trust_new_key))
        .change::<ChangeServerKey>(routes!(change_key))
}

/// Other teams see a shared server too, and so does everyone who can make something on it, but its
/// address stays empty for them.
#[derive(Debug, Serialize, ToSchema)]
pub struct Server {
    pub id: String,
    /// Empty means every team can use it.
    pub team_id: Option<String>,
    pub name: String,
    pub kind: ServerKind,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    /// `run`, `build` or both.
    pub roles: Vec<String>,
    pub builds_at_once: i64,
    /// Memory for one build. Empty means half of the server's, at least 1024 and at most 8192.
    pub build_memory_mb: Option<i64>,
    /// After this, a build is stopped. Empty means 60.
    pub build_minutes: Option<i64>,
    /// `waiting` until it was checked, then `online` or `offline`.
    pub status: String,
    pub last_seen_at: Option<i64>,
    /// The server that Podnest connects through. Empty means directly.
    pub via_id: Option<String>,
}

impl From<servers::Model> for Server {
    fn from(row: servers::Model) -> Self {
        Self {
            id: row.id,
            team_id: row.team_id,
            name: row.name,
            kind: row.kind,
            host: row.host,
            port: row.port,
            username: row.username,
            roles: serde_json::from_value(row.roles.0).unwrap_or_default(),
            builds_at_once: row.builds_at_once,
            build_memory_mb: row.build_memory_mb,
            build_minutes: row.build_minutes,
            status: row.status,
            last_seen_at: row.last_seen_at,
            via_id: row.via_id,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ServerDetails {
    #[serde(flatten)]
    pub server: Server,
    /// The line to add to `.ssh/authorized_keys` on the server.
    pub public_key: Option<String>,
    /// The key that takes its place once it has signed in. Empty if none waits.
    pub next_public_key: Option<String>,
    /// Of the server's own key, to compare with `ssh-keygen -l` there. Empty until the first
    /// connection.
    pub fingerprint: Option<String>,
    /// A check was ordered and has not ended.
    pub checking: bool,
    /// Why the last check failed, for people.
    pub problem: Option<String>,
    /// Only if Podnest rented it from a cloud.
    pub rented: Option<cloud::RentedServer>,
}

fn target(server: &servers::Model, instance_team: &str) -> Target {
    Target {
        team_id: server.team_id.clone().unwrap_or_else(|| instance_team.to_owned()),
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(server.id.clone()),
    }
}

/// The teams in which the caller can make something that runs on a server, maybe in only one
/// project or environment.
fn makes_in(places: &Places, caller: &Caller) -> HashSet<String> {
    let ids = ["services.create", "databases.create"]
        .into_iter()
        .flat_map(|permission| places.with(&caller.access, permission, "server"));
    ids.filter_map(|id| Some(places.get(&id)?.project.team_id.clone())).collect()
}

/// Whether someone may see that a server exists, without its address. Either it is shared and their
/// team can use it, or they have to choose where something new of them runs.
fn may_use(caller: &Caller, makes_in: &HashSet<String>, server: &servers::Model) -> bool {
    let own = |team_id| {
        let target = Target { team_id, ..target(server, "") };
        caller.access.allows("servers.read", &target)
    };
    match &server.team_id {
        Some(team_id) => makes_in.contains(team_id),
        None => !makes_in.is_empty() || caller.access.team_ids().into_iter().any(own),
    }
}

fn without_address(server: Server) -> Server {
    Server { host: None, port: None, username: None, via_id: None, ..server }
}

async fn find(db: &impl ConnectionTrait, id: &str) -> Result<servers::Model> {
    let row = servers::Entity::find_by_id(id).one(db).await?;
    row.ok_or_else(|| Error::not_found("server"))
}

/// The names of those servers that the caller may see, by ID.
pub(super) async fn names(
    db: &impl ConnectionTrait,
    caller: &Caller,
    places: &Places,
    ids: BTreeSet<&str>,
) -> podnest_core::Result<HashMap<String, String>> {
    let first = instance_team(db).await?;
    let rows = servers::Entity::find().filter(servers::Column::Id.is_in(ids)).all(db).await?;
    let makes_in = makes_in(places, caller);
    Ok(rows
        .into_iter()
        .filter(|row| {
            caller.access.allows("servers.read", &target(row, &first))
                || may_use(caller, &makes_in, row)
        })
        .map(|row| (row.id, row.name))
        .collect())
}

/// Servers you can use
#[utoipa::path(get, path = "/servers", operation_id = "list_servers", params(PageQuery),
    responses((status = 200, body = Page<Server>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Server>> {
    let db = state.cx.db.read();
    let first = instance_team(db).await?;
    let rows = servers::Entity::find().filter(
        Condition::any()
            .add(servers::Column::TeamId.is_null())
            .add(servers::Column::TeamId.is_in(caller.access.team_ids())),
    );
    let makes_in = makes_in(&Places::load(db, &caller.access).await?, &caller);
    let show = |row: servers::Model| {
        if caller.access.allows("servers.read", &target(&row, &first)) {
            Some(row.into())
        } else {
            may_use(&caller, &makes_in, &row).then(|| without_address(row.into()))
        }
    };
    let id_of = |row: &servers::Model| row.id.clone();
    let page = page.read(db, rows, servers::Column::Id, Order::OldestFirst, id_of, show).await?;
    Ok(Json(page))
}

/// One server
#[utoipa::path(get, path = "/servers/{id}", operation_id = "read_server",
    params(("id" = String, Path)), responses((status = 200, body = ServerDetails)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<ServerDetails> {
    let db = state.cx.db.read();
    let row = find(db, &id).await?;
    let allowed = caller.require("servers.read", &target(&row, &instance_team(db).await?));
    let makes_in = makes_in(&Places::load(db, &caller.access).await?, &caller);
    if allowed.is_err() && may_use(&caller, &makes_in, &row) {
        return Ok(Json(ServerDetails {
            server: without_address(row.into()),
            public_key: None,
            next_public_key: None,
            fingerprint: None,
            checking: false,
            problem: None,
            rented: None,
        }));
    }
    allowed?;

    let (public_key, next_public_key, host_key, rented) = match row.kind {
        ServerKind::Local => (None, None, None, None),
        _ => {
            let credentials = Credentials::open(&state.cx.secrets, &row)?;
            let next = credentials.next.map(|next| next.public_key);
            (Some(credentials.public_key), next, credentials.host_key, credentials.rented)
        }
    };
    let last = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(check_group(&row.id)))
        .order_by_desc(jobs::Column::Id)
        .one(db)
        .await?;
    let is = |state| last.as_ref().is_some_and(|job| job.state == state);
    Ok(Json(ServerDetails {
        public_key,
        next_public_key,
        fingerprint: host_key.as_deref().map(fingerprint).transpose()?,
        checking: is(JobState::Waiting) || is(JobState::Running),
        problem: if is(JobState::Failed) { last.and_then(|job| job.error) } else { None },
        rented: rented.map(Into::into),
        server: row.into(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewServer {
    /// Empty means every team can use it. Only the first team may add such a server.
    pub team_id: Option<String>,
    pub name: String,
    /// Its IP address or name.
    pub host: String,
    /// Empty means 22.
    pub port: Option<i64>,
    /// Empty means `root`. Others need `sudo` without a password.
    pub username: Option<String>,
    /// In OpenSSH's format, without a password. Empty makes a new key pair.
    #[schema(value_type = Option<String>)]
    pub private_key: Option<Secret>,
    /// `run`, `build` or both, which is also the default.
    pub roles: Option<Vec<String>>,
    /// Empty means 1.
    pub builds_at_once: Option<i64>,
    /// The ID of another server of the same team to connect through, for a server in a network of
    /// its own. Empty means directly.
    pub via_id: Option<String>,
}

/// Add a server. Put its public key on the server, then check it
#[utoipa::path(post, path = "/servers", operation_id = "create_server",
    request_body = NewServer, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewServer>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    let mut action = AddServer::new(
        new.team_id,
        new.name,
        new.host,
        new.port.unwrap_or(22),
        new.username.unwrap_or_else(|| "root".to_owned()),
        new.private_key,
    )?;
    if let Some(roles) = new.roles {
        action.roles = roles;
    }
    if let Some(count) = new.builds_at_once {
        action.builds_at_once = count;
    }
    action.via_id = new.via_id.filter(|id| !id.is_empty());
    caller.change(&state, plan, action).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditServer {
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub roles: Option<Vec<String>>,
    pub builds_at_once: Option<i64>,
    /// The ID of another server of the same team to connect through. An empty text means directly.
    pub via_id: Option<String>,
    /// Between 256 and 1048576. `null` goes back to half of the server's memory
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub build_memory_mb: Option<Option<i64>>,
    /// Between 1 and 1440. `null` goes back to an hour
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<i64>)]
    pub build_minutes: Option<Option<i64>>,
}

/// Change a server. After a new address, port, user or way it must be checked again
#[utoipa::path(patch, path = "/servers/{id}", operation_id = "change_server",
    params(("id" = String, Path)), request_body = EditServer,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditServer>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    let action = UpdateServer {
        id,
        name: edit.name,
        host: edit.host,
        port: edit.port,
        username: edit.username,
        roles: edit.roles,
        builds_at_once: edit.builds_at_once,
        via_id: edit.via_id,
        build_memory_mb: edit.build_memory_mb,
        build_minutes: edit.build_minutes,
    };
    caller.change(&state, plan, action).await
}

/// Forget a server. Nothing on it is touched
#[utoipa::path(delete, path = "/servers/{id}", operation_id = "delete_server",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    caller.change(&state, plan, DeleteServer { id }).await
}

/// Connect to a server and make it ready
///
/// It installs Docker if it is missing. Read the server to see how it went.
#[utoipa::path(post, path = "/servers/{id}/check", operation_id = "check_server",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn check(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    caller.change(&state, plan, CheckServer { id }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewKey {
    /// Of the new key, as `ssh-keygen -l` shows it on the server, such as `SHA256:…`.
    pub fingerprint: String,
}

/// Accept the new key of a server that was installed again
///
/// Only the key with this fingerprint is accepted. The failed check names it: compare it with
/// what the server itself says.
#[utoipa::path(post, path = "/servers/{id}/trust-new-key", operation_id = "trust_new_server_key",
    params(("id" = String, Path)), request_body = NewKey, responses((status = 200, body = Changed<Id>)))]
async fn trust_new_key(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewKey>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    caller.change(&state, plan, TrustNewKey { id, fingerprint: new.fingerprint }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct OtherKey {
    /// In OpenSSH's format, without a password. Empty makes a new key pair.
    #[schema(value_type = Option<String>)]
    pub private_key: Option<Secret>,
    /// Takes the old key off the server once the new one works. Leave it there if other programs
    /// sign in with it.
    pub remove_old: bool,
}

/// Sign in to a server with another key
///
/// Podnest puts the new key on the server, and uses it only after it has signed in with it. If that
/// fails, the old key stays. Read the server to see how it went.
#[utoipa::path(post, path = "/servers/{id}/change-key", operation_id = "change_server_key",
    params(("id" = String, Path)), request_body = OtherKey,
    responses((status = 200, body = Changed<Id>)))]
async fn change_key(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<OtherKey>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    let action = ChangeServerKey::new(id, new.private_key, new.remove_old)?;
    caller.change(&state, plan, action).await
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ServerUsage {
    pub at: i64,
    /// Thousandths of one core that were busy.
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    /// Not measured for servers yet, so always 0.
    pub net_in: i64,
    /// Not measured for servers yet, so always 0.
    pub net_out: i64,
    /// What the server has: 1000 for each core. Empty if it was not saved then.
    pub cpu_total_milli: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub disk_total_bytes: Option<i64>,
    /// The part of the disk that the server uses as memory. Empty if it was not saved then.
    pub swap_bytes: Option<i64>,
    /// 0 if the server has none.
    pub swap_total_bytes: Option<i64>,
}

impl From<usage_samples::Model> for ServerUsage {
    fn from(row: usage_samples::Model) -> Self {
        Self {
            at: row.at,
            cpu_milli: row.cpu_milli,
            memory_bytes: row.memory_bytes,
            disk_bytes: row.disk_bytes,
            net_in: row.net_in,
            net_out: row.net_out,
            cpu_total_milli: row.cpu_total_milli,
            memory_total_bytes: row.memory_total_bytes,
            disk_total_bytes: row.disk_total_bytes,
            swap_bytes: row.swap_bytes,
            swap_total_bytes: row.swap_total_bytes,
        }
    }
}

/// Memory, CPU and disk over time
///
/// The newest first. It is empty while monitoring is switched off.
#[utoipa::path(get, path = "/servers/{id}/usage", operation_id = "get_servers_id_usage",
    params(("id" = String, Path), PageQuery),
    responses((status = 200, body = Page<ServerUsage>)))]
async fn usage(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<ServerUsage>> {
    let db = state.cx.db.read();
    let row = servers::Entity::find_by_id(&id).one(db).await?;
    let row = row.ok_or_else(|| Error::not_found("server"))?;
    caller.require("usage.read", &target(&row, &instance_team(db).await?))?;
    let samples = usage_samples::Entity::find().filter(usage_samples::Column::ServerId.eq(id));
    let page = page.read(
        state.cx.db.usage(),
        samples,
        usage_samples::Column::Id,
        Order::NewestFirst,
        |row| row.id.clone(),
        |row| Some(row.into()),
    );
    Ok(Json(page.await?))
}

/// Memory, CPU and disk for a chart, up to 30 days
#[utoipa::path(get, path = "/servers/{id}/usage/history",
    operation_id = "read_server_usage_history",
    params(("id" = String, Path), Since), responses((status = 200, body = UsageHistory)))]
async fn usage_history(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(since): Query<Since>,
) -> Answer<UsageHistory> {
    let db = state.cx.db.read();
    let row = servers::Entity::find_by_id(&id).one(db).await?;
    let row = row.ok_or_else(|| Error::not_found("server"))?;
    caller.require("usage.read", &target(&row, &instance_team(db).await?))?;
    Ok(Json(usage_history::read(&state, Of::Server, &id, &since).await?))
}
