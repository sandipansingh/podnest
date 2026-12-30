//! The login gate: only signed-in people who may see an app can open it.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{environments, projects, services},
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, EntityTrait, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, register_action};

/// The name of the job's handler in `engine`, which builds the routes again from the database. The
/// payload also holds the `service_id`.
pub const APPLY: &str = "routes.apply";

/// Where the switch is kept in `services.settings`, so that a copy of a service has a gate too.
/// Only [`SetLoginGate`] may change it.
pub const SETTING: &str = "login_gate";

/// What a person needs to pass the gate. The built-in roles all have it.
pub const PERMISSION: &str = "services.read";

/// Whether visitors have to sign in. `engine` asks this for every address of the service.
pub fn is_on(service: &services::Model) -> bool {
    on_in(&service.settings.0)
}

/// A value that makes no sense counts as on, so that damage never opens an app.
fn on_in(settings: &Value) -> bool {
    !matches!(settings.get(SETTING), None | Some(Value::Null | Value::Bool(false)))
}

/// A service that is not in the bin, and where it belongs.
pub async fn find(db: &impl ConnectionTrait, id: &str) -> Result<(services::Model, Target)> {
    let missing = || Error::not_found("service");
    let service = services::Entity::find_by_id(id).one(db).await?;
    let service = service.filter(|service| service.deleted_at.is_none()).ok_or_else(missing)?;
    let environment = environments::Entity::find_by_id(&service.environment_id).one(db).await?;
    let environment = environment.ok_or_else(missing)?;
    let project = projects::Entity::find_by_id(&environment.project_id).one(db).await?;
    let target = Target {
        team_id: project.ok_or_else(missing)?.team_id,
        project_id: Some(environment.project_id),
        environment_id: Some(environment.id),
        kind: "service",
        id: Some(service.id.clone()),
    };
    Ok((service, target))
}

#[derive(Debug, Serialize)]
pub struct GateState {
    pub on: bool,
}

/// Switches the login gate of a service on or off.
#[derive(Serialize, Deserialize)]
pub struct SetLoginGate {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetLoginGate);

#[async_trait]
impl Action for SetLoginGate {
    const NAME: &'static str = "gate.set";
    const PERMISSION: &'static str = "services.update";
    // Off opens the app to everyone, and on locks its visitors out.
    const RISK: Risk = Risk::Risky;
    type Output = GateState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(&**tx, &self.service_id).await?.1)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (service, _) = find(&**tx, &self.service_id).await?;
        if service.kind == ServiceKind::Database {
            return Err(Error::conflict("A database has no web address, so it needs no gate."));
        }
        let before = is_on(&service);
        let warning = match (before, self.on) {
            (true, false) => Some("Everyone on the internet can open it."),
            (false, true) => Some("Visitors have to sign in, and so do other programs."),
            _ => None,
        };
        Ok(Change {
            before: json!({ SETTING: before }),
            after: json!({ SETTING: self.on }),
            warnings: warning.map(str::to_owned).into_iter().collect(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(GateState, Undo)> {
        let (service, _) = find(&**tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": is_on(&service) }),
            expects: json!({ SETTING: self.on }),
        };
        let mut settings = service.settings.clone();
        settings.0[SETTING] = json!(self.on);
        let mut row = service.into_active_model();
        row.settings = Set(settings);
        row.update(&**tx).await?;
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": APPLY, "service_id": self.service_id }),
            // Caddy runs here, also for apps on other servers.
            server_id: LOCAL_SERVER.to_owned(),
            group_key: None,
            run_at_ms: cx.clock.now_ms(),
        };
        enqueue(tx, job).await?;
        Ok((GateState { on: self.on }, undo))
    }
}

#[cfg(test)]
mod tests;
