//! Moving an app, database or Compose project to another server. The work itself is the job `move` in `engine`.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{jobs, servers, service_servers, services, settings, volumes},
    kinds::{JobState, ServiceKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Feature, Ref, Risk, Target, Undo,
    areas::{
        backups::refuse_while_going_back,
        databases,
        deploy_times::is_deploying,
        deploys::{is_stopped, switch_group},
        host_network, ports,
        servers::{OFFLINE, WAITING, check_place},
        services::Found,
        swarm,
        templates::TemplateSettings,
    },
    register_action,
};

/// The name of the job's handler in `engine`. The payload also has `deploy_id`, the live version
/// or null, and `server_id`, where the app goes.
pub const HANDLER: &str = "move";

/// A server that an app has left, and which still serves it for a while: visitors come there until
/// everybody knows the new address.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Left {
    pub server_id: String,
    /// The version that runs there.
    pub deploy_id: String,
    pub until_ms: i64,
    /// The earlier versions, whose images are only there.
    pub earlier: Vec<String>,
    /// It is a copy of the data of a service, which does not run there. Nobody is sent to it.
    #[serde(default)]
    pub data: bool,
}

/// The rows in `settings` end with the ID of the service, so emptying the bin removes them.
const KEY: &str = "moved:";

/// All servers that apps have left, each with the ID of its app.
pub async fn all_left(db: &impl ConnectionTrait) -> Result<Vec<(String, Left)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut all = Vec::new();
    for row in rows.all(db).await? {
        let Some(service_id) = row.key.strip_prefix(KEY) else { continue };
        let left: Vec<Left> = read(&row)?;
        all.extend(left.into_iter().map(|left| (service_id.to_owned(), left)));
    }
    Ok(all)
}

/// The services that moved away from a server, which still has something of them. It must not go
/// before them while it can be cleaned up.
pub async fn left_on(db: &impl ConnectionTrait, server_id: &str) -> Result<Vec<String>> {
    let all = all_left(db).await?.into_iter();
    Ok(all.filter(|(_, left)| left.server_id == server_id).map(|(id, _)| id).collect())
}

/// Lets `engine` forget at its next look what a server still has, because the server goes too.
pub(super) async fn end_left_on(tx: &WriteTx, server_id: &str) -> Result<()> {
    for service_id in left_on(&**tx, server_id).await? {
        let mut all = left(&**tx, &service_id).await?;
        for left in all.iter_mut().filter(|left| left.server_id == server_id) {
            left.until_ms = 0;
        }
        save_left(tx, &service_id, &all).await?;
    }
    Ok(())
}

/// The servers that one app has left.
pub async fn left(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<Left>> {
    let key = settings::Column::Key.eq(format!("{KEY}{service_id}"));
    let row = settings::Entity::find().filter(key).one(db).await?;
    row.as_ref().map_or(Ok(Vec::new()), read)
}

fn read(row: &settings::Model) -> Result<Vec<Left>> {
    let value = row.value.as_ref().map(|value| value.0.clone()).unwrap_or_default();
    serde_json::from_value(value).map_err(|error| Error::Internal(error.into()))
}

/// Only for `engine`.
pub async fn save_left(tx: &WriteTx, service_id: &str, left: &[Left]) -> Result<()> {
    let key = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if !left.is_empty() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(left)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Whether an app is on its way to another server.
pub async fn is_moving(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    Ok(open.iter().any(|job| job.payload.0["handler"] == HANDLER))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveState {
    Moving,
    /// It still runs on the server where it was.
    Failed,
}

/// How the last move of a service went. All of it is null if there was none, or it worked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LastMove {
    pub state: Option<MoveState>,
    /// Where it goes, or should have gone
    pub server_id: Option<String>,
    /// Why it failed
    pub error: Option<String>,
}

pub async fn last_move(db: &impl ConnectionTrait, service_id: &str) -> Result<LastMove> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(service_id)))
        // IDs sort by time.
        .order_by_desc(jobs::Column::Id)
        .all(db)
        .await?;
    let Some(job) = jobs.into_iter().find(|job| job.payload.0["handler"] == HANDLER) else {
        return Ok(LastMove::default());
    };
    let state = match job.state {
        JobState::Waiting | JobState::Running => MoveState::Moving,
        JobState::Failed => MoveState::Failed,
        JobState::Done | JobState::Canceled => return Ok(LastMove::default()),
    };
    let server_id = job.payload.0["server_id"].as_str().map(str::to_owned);
    // A job that waits for its next try still has the reason of the last one.
    let error = job.error.filter(|_| state == MoveState::Failed);
    Ok(LastMove { state: Some(state), server_id, error })
}

/// An app can have the folder of a database that is a file, such as SQLite. Then both must stay on one
/// server, or the app would go on writing into the old copy.
pub async fn refuse_shared(db: &impl ConnectionTrait, service_id: &str) -> Result<()> {
    let message =
        "It uses the network of its server, which cannot move with it. Switch that off first.";
    host_network::refuse(db, service_id, message).await?;
    let folders = || {
        volumes::Entity::find()
            .filter(volumes::Column::Kind.eq(VolumeKind::Database))
            .filter(volumes::Column::DeletedAt.is_null())
    };
    let its_own = folders().filter(volumes::Column::ServiceId.eq(service_id));
    if its_own.one(db).await?.is_some() {
        return Err(Error::conflict(
            "It has the folder of a database, which is a file on this server. Take the folder away \
             first, under Volumes.",
        ));
    }
    let of_server = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Folder))
        .filter(volumes::Column::DeletedAt.is_null());
    if of_server.one(db).await?.is_some() {
        return Err(Error::conflict(
            "It has a folder of its server, which cannot move with it. Take the folder away first.",
        ));
    }
    // In such a row, this is the ID of the service that has the data.
    let of_others = folders().filter(volumes::Column::MarkerId.eq(service_id));
    if of_others.one(db).await?.is_some() {
        return Err(Error::conflict(
            "Other apps have the folder of this database on this server. Take it away \
             from them and restart them first.",
        ));
    }
    Ok(())
}

/// Moves an app to another server. It changes nothing until the app runs and answers there.
#[derive(Serialize, Deserialize)]
pub struct MoveService {
    pub id: String,
    pub server_id: String,
    /// How long the old server goes on serving the app, because an address needs time to lead
    /// somewhere else.
    pub old_server_hours: u32,
}

impl MoveService {
    /// Most answers of a name server are forgotten after an hour, and some after a day.
    pub fn new(id: impl Into<String>, server_id: impl Into<String>) -> Self {
        Self { id: id.into(), server_id: server_id.into(), old_server_hours: 24 }
    }
}

register_action!(MoveService);

/// What a move needs in this version of Podnest. Going back to a server that it has just left always
/// works.
pub async fn needed(
    db: &impl ConnectionTrait,
    service: &services::Model,
    to: &str,
) -> Result<Vec<Feature>> {
    if left(db, &service.id).await?.iter().any(|left| left.server_id == to) {
        return Ok(Vec::new());
    }
    let keeps_data = service.kind != ServiceKind::App || has_volumes(db, &service.id).await?;
    Ok(vec![if keeps_data { Feature::MoveData } else { Feature::MoveApp }])
}

/// Also counts those in the bin, because someone may want them back.
pub async fn has_volumes(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let volumes = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(service_id));
    Ok(volumes.one(db).await?.is_some())
}

/// Podnest's own server is called "This server" at first.
fn in_a_sentence(name: &str) -> &str {
    if name == "This server" { "this server" } else { name }
}

#[async_trait]
impl Action for MoveService {
    const NAME: &'static str = "services.move";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.id).await?;
        let mut needs = databases::needs_to_move(&**tx, &found.service).await?;
        if found.service.kind == ServiceKind::Database {
            needs.push(("databases.update".to_owned(), found.target()));
        }
        Ok(needs)
    }

    async fn needs_feature(&self, tx: &WriteTx) -> Result<Vec<Feature>> {
        let service = Found::find_active(&**tx, &self.id).await?.service;
        needed(&**tx, &service, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, place } = Found::find_active(&**tx, &self.id).await?;
        let is_app = service.kind == ServiceKind::App;
        refuse_while_going_back(&**tx, &service.id).await?;
        refuse_shared(&**tx, &service.id).await?;
        if self.old_server_hours > 168 {
            return Err(Error::invalid("old_server_hours", "It may be at most 168, a week."));
        }
        if service.settings.0["server_folders"].as_array().is_some_and(|all| !all.is_empty()) {
            return Err(Error::conflict(
                "This project uses folders of its server, which cannot move with it.",
            ));
        }
        let on_swarm = service.settings.0["swarm"] == json!(true);
        if on_swarm || swarm::placed(&**tx, &service.id).await?.is_some() {
            return Err(Error::conflict(
                "This project runs on a Docker Swarm. Switch that off and deploy it first.",
            ));
        }
        let has_data = !is_app || has_volumes(&**tx, &service.id).await?;
        if service.kind == ServiceKind::Template && TemplateSettings::of(&service)?.update.is_some()
        {
            return Err(Error::conflict("Its last update is not finished. Wait until it is."));
        }
        let to = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        let to = check_place(to, &place.project.team_id)?;
        if to.id == service.server_id {
            return Err(Error::conflict(format!(
                "This app is already on {}.",
                in_a_sentence(&to.name)
            )));
        }
        let app = Found { service, place };
        ports::check_move(&**tx, &app, &to.id).await?;
        let Found { service, .. } = app;
        let from = servers::Entity::find_by_id(&service.server_id).one(&**tx).await?;
        let from = from.ok_or_else(|| Error::not_found("server"))?;
        for server in [&from, &to] {
            if [WAITING, OFFLINE].contains(&&*server.status) {
                return Err(Error::conflict(format!(
                    "Podnest cannot reach {} now.",
                    in_a_sentence(&server.name)
                )));
            }
        }
        let spread = service_servers::Column::ServiceId.eq(&service.id);
        if service_servers::Entity::find().filter(spread).one(&**tx).await?.is_some() {
            return Err(Error::conflict(
                "This app runs on several servers. Take it back to one server first.",
            ));
        }
        if is_deploying(&**tx, &service.id).await? {
            return Err(Error::conflict("Wait until the running deploy is over."));
        }
        if is_moving(&**tx, &service.id).await? {
            return Err(Error::conflict("This app is already moving."));
        }
        // The changes of a database have its own ID as their group.
        let open = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(&service.id))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
        if open.one(&**tx).await?.is_some() {
            return Err(Error::conflict("Wait until its last change or backup is done."));
        }

        let (from_name, to_name) = (in_a_sentence(&from.name), in_a_sentence(&to.name));
        let mut warnings = vec![format!(
            "Its addresses must lead to {to_name}{}.",
            to.host.as_ref().map(|host| format!(" ({host})")).unwrap_or_default(),
        )];
        let hours = self.old_server_hours;
        warnings.extend(match (has_data, hours) {
            (false, 0) => vec![format!("Visitors who still come to {from_name} find nothing.")],
            (false, _) => vec![format!(
                "For {hours} more hours it runs on both servers, because some visitors still come \
                 to {from_name}. There it keeps today's version. If it also does work in the \
                 background, both do it."
            )],
            (true, _) => vec![
                "It stops while its data is copied and compared. With a lot of data, that can take \
                 hours."
                    .into(),
                format!(
                    "{} keeps a copy of the data as it was at the move, for {hours} hours. Then the \
                     copy is removed.",
                    from.name
                ),
            ],
        });
        warnings.push(if is_app {
            "Earlier versions stay behind, so you cannot go back to them after the move.".into()
        } else if service.kind == ServiceKind::Database {
            "Apps that use it from another server need a public port.".into()
        } else {
            "Earlier versions that were built here must be deployed again after the move.".into()
        });
        if is_stopped(&**tx, &service.id).await? {
            warnings.push(format!(
                "It is stopped, so Podnest cannot try whether it works on {to_name}. You see that \
                 once someone starts it."
            ));
        }
        let neighbors: Vec<String> = services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(&service.environment_id))
            .filter(services::Column::DeletedAt.is_null())
            .filter(services::Column::ServerId.eq(&from.id))
            .filter(services::Column::Id.ne(&service.id))
            .all(&**tx)
            .await?
            .into_iter()
            .map(|service| service.name)
            .collect();
        if !neighbors.is_empty() {
            warnings.push(format!(
                "These stay on {from_name}, and neither side can reach the other by its name any \
                 more: {}.",
                neighbors.join(", ")
            ));
        }
        Ok(Change {
            before: json!({ "server_id": from.id }),
            after: json!({ "server_id": to.id }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = Found::find_active(&**tx, &self.id).await?.service;
        let job = NewJob {
            kind: JobKind::Switch,
            payload: json!({
                "handler": HANDLER,
                "service_id": service.id,
                "deploy_id": service.live_deploy_id,
                "server_id": self.server_id,
                "old_server_hours": self.old_server_hours,
            }),
            server_id: service.server_id.clone(),
            group_key: Some(switch_group(&service.id)),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!(Self { server_id: service.server_id, ..Self::new(&service.id, "") }),
            // If the move fails, there is nothing to undo.
            expects: json!({ "server_id": self.server_id }),
        };
        Ok((Ref { id: service.id }, undo))
    }
}

#[cfg(test)]
mod tests;
