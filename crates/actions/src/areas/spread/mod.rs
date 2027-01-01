//! One app on several servers. Its own server receives all visitors, runs one copy and shares the
//! requests with the copies on the others. The work itself is in `spread` in `engine`.

mod key;
mod state;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, servers, service_servers, services, volumes},
    kinds::{JobState, ServerKind, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use key::{Key, NAME, forget_keys, keys};
pub use state::{CopyState, State, save_states, states};

use crate::{
    Action, Change, Cx, Feature, Ref, Risk, Target, Undo,
    areas::{
        backups::refuse_while_going_back,
        deploys::switch_group,
        host_network,
        moves::is_moving,
        ports,
        servers::{ONLINE, check_place},
        services::{Found, Reach},
        teams::limits,
    },
    register_action,
};

/// The name of the job's handler in `engine`. The payload has `service_id`.
pub const HANDLER: &str = "spread";
/// Removes an app from servers. The payload has `service_id` and `left`, the servers that lose their
/// copy.
pub const LEAVE: &str = "spread.leave";
/// Visitors who are on a server that loses its copy get this long to finish.
const GRACE_MS: i64 = 30 * 1000;
/// Each needs a connection of its own from the app's server.
const MOST_COPIES: usize = 10;

/// The servers that run a copy of an app, besides its own server.
pub async fn copies_of(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<String>> {
    let rows = service_servers::Entity::find();
    let rows = rows.filter(service_servers::Column::ServiceId.eq(service_id)).all(db).await?;
    let servers: BTreeSet<String> = rows.into_iter().map(|row| row.server_id).collect();
    Ok(servers.into_iter().collect())
}

/// Every copy as the IDs of its service and its server.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, String)>> {
    let rows = service_servers::Entity::find().all(db).await?;
    Ok(rows.into_iter().map(|row| (row.service_id, row.server_id)).collect())
}

/// Asks `engine` to bring the copies of an app to what the database says.
pub async fn ask(cx: &Cx, tx: &WriteTx, service: &services::Model) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({ "handler": HANDLER, "service_id": service.id }),
        server_id: service.server_id.clone(),
        group_key: Some(switch_group(&service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Has an app removed from servers after a while. These jobs have a line of their own, because going
/// to another version cancels what waits in the app's line.
pub async fn leave_after(
    tx: &WriteTx,
    service: &services::Model,
    left: &[String],
    run_at_ms: i64,
) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({ "handler": LEAVE, "service_id": service.id, "left": left }),
        server_id: service.server_id.clone(),
        group_key: Some(leave_group(&service.id)),
        run_at_ms,
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

fn leave_group(service_id: &str) -> String {
    format!("{LEAVE}:{service_id}")
}

/// Whether an app may still run on a server that lost its copy.
pub async fn is_leaving(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(leave_group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.one(db).await?.is_some())
}

/// Chooses the servers that run a copy of an app, besides its own server. None means that it runs
/// only there.
#[derive(Serialize, Deserialize)]
pub struct Spread {
    pub id: String,
    pub server_ids: BTreeSet<String>,
}

register_action!(Spread);

impl Spread {
    pub fn new<T: Into<String>>(
        id: impl Into<String>,
        servers: impl IntoIterator<Item = T>,
    ) -> Self {
        Self { id: id.into(), server_ids: servers.into_iter().map(Into::into).collect() }
    }
}

#[async_trait]
impl Action for Spread {
    const NAME: &'static str = "services.spread";
    const PERMISSION: &'static str = "services.update";
    /// The app and its secrets go to other servers, or a part of what serves its visitors goes.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.target())
    }

    /// An app that has copies already may lose some of them, or all.
    async fn needs_feature(&self, tx: &WriteTx) -> Result<Vec<Feature>> {
        let before = copies_of(&**tx, &self.id).await?;
        let more = self.server_ids.iter().any(|id| !before.contains(id));
        Ok(if more { vec![Feature::SeveralServers] } else { Vec::new() })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, place } = Found::find_active(&**tx, &self.id).await?;
        let before = copies_of(&**tx, &service.id).await?;
        let (mut names, mut addresses) = (Vec::new(), Vec::new());
        for id in &self.server_ids {
            let server = servers::Entity::find_by_id(id).one(&**tx).await?;
            // One that already has a copy may keep it.
            let server = if before.contains(id) {
                server.ok_or_else(|| Error::not_found("server"))?
            } else {
                check_place(server, &place.project.team_id)?
            };
            if server.id == service.server_id {
                return Err(Error::conflict(format!(
                    "{} is the app's own server, so it runs there anyway.",
                    server.name
                )));
            }
            if server.kind == ServerKind::Local {
                return Err(Error::conflict(
                    "Podnest's own server can only be the main server of an app. Move the app \
                     there first, and then add the other servers.",
                ));
            }
            // One that is there already may be away for a moment.
            if !before.contains(id) {
                let host = server.host.filter(|host| !host.is_empty());
                let (Some(host), ONLINE) = (host, &*server.status) else {
                    return Err(Error::conflict(format!(
                        "Podnest cannot reach {} now.",
                        server.name
                    )));
                };
                addresses.push(format!("{} ({host})", server.name));
            }
            names.push(server.name);
        }
        let mut warnings = Vec::new();
        // Going back to one server is always possible.
        if !self.server_ids.is_empty() {
            if Reach::of(&service) != Reach::Public {
                return Err(Error::conflict(
                    "Only an app that everyone can open runs on several servers, because they share \
                     its visitors.",
                ));
            }
            check(tx, &service, self.server_ids.len()).await?;
            refuse_while_going_back(&**tx, &service.id).await?;
        }
        if !addresses.is_empty() {
            let server = servers::Entity::find_by_id(&service.server_id).one(&**tx).await?;
            let own = server.map(|server| server.name).unwrap_or_default();
            warnings.push(format!(
                "Visitors still come to {own}. It must reach port 443 of {}.",
                addresses.join(", ")
            ));
            warnings.push(
                "Each copy works for itself. What one keeps in its memory or its files, such as \
                 sign-ins or uploads, the others do not have, and work in the background is done \
                 by each of them."
                    .to_owned(),
            );
            let neighbors: Vec<String> = services::Entity::find()
                .filter(services::Column::EnvironmentId.eq(&service.environment_id))
                .filter(services::Column::DeletedAt.is_null())
                .filter(services::Column::Id.ne(&service.id))
                .all(&**tx)
                .await?
                .into_iter()
                .map(|service| service.name)
                .collect();
            if !neighbors.is_empty() {
                warnings.push(format!(
                    "The copies cannot reach these by their names: {}. An app that needs one of \
                     them does not start on the other servers.",
                    neighbors.join(", ")
                ));
            }
        }
        Ok(Change {
            before: json!({ "server_ids": before }),
            after: json!({ "server_ids": self.server_ids, "servers": names }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = Found::find_active(&**tx, &self.id).await?.service;
        let before = copies_of(&**tx, &service.id).await?;
        let left: Vec<String> =
            before.iter().filter(|id| !self.server_ids.contains(*id)).cloned().collect();
        service_servers::Entity::delete_many()
            .filter(service_servers::Column::ServiceId.eq(&service.id))
            .filter(service_servers::Column::ServerId.is_in(&left))
            .exec(&**tx)
            .await?;
        for id in self.server_ids.iter().filter(|id| !before.contains(id)) {
            service_servers::Entity::insert(service_servers::ActiveModel {
                id: Set(new_id("ssv")),
                service_id: Set(service.id.clone()),
                server_id: Set(id.clone()),
                replicas: Set(1),
            })
            .exec_without_returning(&**tx)
            .await?;
            Key::ensure(cx, tx, id).await?;
        }
        // Each copy may use as much as the first one. Fewer copies are always fine.
        if self.server_ids.iter().any(|id| !before.contains(id)) {
            limits::hold(tx, &service.environment_id, Some(&service.id)).await?;
        }
        ask(cx, tx, &service).await?;
        if !left.is_empty() {
            leave_after(tx, &service, &left, cx.clock.now_ms() + GRACE_MS).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!(Self::new(&service.id, before)),
            expects: json!({ "server_ids": self.server_ids }),
        };
        Ok((Ref { id: service.id }, undo))
    }
}

/// Whether this app can run on several servers at all.
async fn check(tx: &WriteTx, service: &services::Model, copies: usize) -> Result<()> {
    if service.kind != ServiceKind::App {
        return Err(Error::conflict("Only an app can run on several servers."));
    }
    if copies > MOST_COPIES {
        return Err(Error::invalid(
            "server_ids",
            format!("An app can run on at most {MOST_COPIES} more servers."),
        ));
    }
    if copies > 0 && service.settings.0["most_copies"].is_u64() {
        return Err(Error::conflict(
            "This app gets more copies when it is busy, and that only works on one server. Take the \
             highest number of copies out of its settings first.",
        ));
    }
    if copies > 0 && service.settings.0["https_inside"] == true {
        return Err(Error::conflict(
            "This app speaks HTTPS inside, and that works only on one server. Switch it off in its \
             settings first.",
        ));
    }
    if copies > 0 && service.settings.0["grpc"] == true {
        return Err(Error::conflict("An app that speaks gRPC can only run on one server."));
    }
    if has_volumes(&**tx, &service.id).await? {
        return Err(Error::conflict(
            "This app keeps data in a volume. A volume is on one server only, so each copy would \
             have other data. Move the data to a database or to S3 storage first.",
        ));
    }
    if copies > 0 {
        let message = "This app uses the network of its server, so it can only run there.";
        host_network::refuse(&**tx, &service.id, message).await?;
    }
    if is_moving(&**tx, &service.id).await? {
        return Err(Error::conflict(
            "This app is moving to another server. Wait until it is there.",
        ));
    }
    Ok(())
}

/// Fails if an app cannot have several copies on the same server.
pub(super) async fn refuse_several(tx: &WriteTx, service_id: &str) -> Result<()> {
    if has_volumes(&**tx, service_id).await? {
        return Err(Error::conflict(
            "This app keeps data in a volume, so it can only have one copy. Most programs damage \
             their files if several copies write to them. Move the data to a database or to S3 \
             storage first.",
        ));
    }
    if !ports::of(&**tx, service_id).await?.is_empty() {
        return Err(Error::conflict(
            "This app has ports of the server, so it can only have one copy. Only one program can \
             have a port. Remove the ports first.",
        ));
    }
    Ok(())
}

/// Fails if the number of copies of an app cannot follow how busy it is.
pub(super) async fn refuse_servers(tx: &WriteTx, service_id: &str) -> Result<()> {
    if copies_of(&**tx, service_id).await?.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(
        "This app runs on several servers, and more copies when it is busy only work on one. Take \
         the app back to one server first.",
    ))
}

/// Fails if an app that speaks only HTTPS inside has copies on other servers.
pub(super) async fn refuse_servers_with_https(tx: &WriteTx, service_id: &str) -> Result<()> {
    if copies_of(&**tx, service_id).await?.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(
        "This app runs on several servers, and HTTPS inside works only on one. Take the app back to \
         one server first.",
    ))
}

/// Fails if an app that speaks gRPC would have copies on other servers.
pub(super) async fn refuse_grpc(tx: &WriteTx, service_id: &str) -> Result<()> {
    if copies_of(&**tx, service_id).await?.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(
        "This app runs on several servers, and an app that speaks gRPC can only run on one. Take \
         the app back to one server first.",
    ))
}

/// Whether only one copy of an app may run on a server, whatever its settings say.
pub async fn is_single(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(has_volumes(db, service_id).await?
        || !ports::of(db, service_id).await?.is_empty()
        || host_network::may_be_there(db, service_id).await?)
}

/// Those in the bin do not count. They cannot come back while the app has copies.
pub async fn has_volumes(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let volumes = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::DeletedAt.is_null());
    Ok(volumes.one(db).await?.is_some())
}
