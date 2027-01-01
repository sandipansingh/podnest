//! The login gate: only signed-in people who may see an app can open it.

use std::collections::HashSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{
        ports,
        previews::open_copies,
        services::Found,
        visitor_access::{self, Shared},
    },
    register_action,
};

/// The name of the job's handler in `engine`, which builds the routes again from the database. The
/// payload also holds the `service_id`.
pub const APPLY: &str = "routes.apply";

/// What a person needs to pass the gate. The built-in roles all have it.
pub const PERMISSION: &str = "services.read";

/// Each gate that is on has a row in `settings` with this and the ID of the service. It is not in
/// `services.settings`, because other actions change those without the approval that this needs.
const KEY: &str = "login_gate:";

/// Whether visitors have to sign in, also because of the environment or project.
pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(is_own_on(db, service_id).await? || is_shared(db, service_id).await?)
}

/// Whether the service itself asks for it.
pub async fn is_own_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    Ok(row.one(db).await?.is_some())
}

/// The IDs of all services whose visitors have to sign in, like `is_on`. `engine` asks this when it
/// builds the routes.
pub async fn all_on(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    let own = rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned()));
    let shared = visitor_access::All::load(db, None).await?;
    Ok(own.chain(shared.with_sign_in().cloned()).collect())
}

/// Only for [`SetLoginGate`], and for actions that make a copy of a service: a copy needs the gate
/// of its original, or everyone could open it.
pub async fn save(tx: &WriteTx, service_id: &str, on: bool) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if on {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key(service_id)),
            value: Set(Some(Json(json!(true)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

async fn is_shared(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let shared = visitor_access::of_service(db, service_id).await?;
    Ok(matches!(shared, Some((_, Shared::SignIn))))
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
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

/// Has `engine` build the routes again, after something changed who may open a service.
pub(in crate::areas) async fn apply_routes(cx: &Cx, tx: &WriteTx, service_id: &str) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": APPLY, "service_id": service_id }),
        // Caddy runs here, also for apps on other servers.
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(tx, job).await?;
    Ok(())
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
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind == ServiceKind::Database {
            return Err(Error::conflict("A database has no web address, so it needs no gate."));
        }
        let before = is_own_on(&**tx, &service.id).await?;
        let warning = match (before, self.on) {
            (true, false) if is_shared(&**tx, &service.id).await? => Some(
                "Visitors still have to sign in, because its environment or project asks for it.",
            ),
            (true, false) => Some("Everyone on the internet can open it."),
            (false, true) => Some("Visitors have to sign in, and so do other programs."),
            _ => None,
        };
        let mut warnings: Vec<String> = warning.map(str::to_owned).into_iter().collect();
        if self.on {
            warnings.extend(ports::unguarded(&**tx, &service.id).await?);
        }
        Ok(Change {
            before: json!({ "login_gate": before }),
            after: json!({ "login_gate": self.on }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(GateState, Undo)> {
        let before = is_own_on(&**tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: json!({ "login_gate": self.on }),
        };
        save(tx, &self.service_id, self.on).await?;
        if self.on {
            // They show the same app. Off is up to a person, for each of them.
            for copy in open_copies(&**tx, &self.service_id).await? {
                save(tx, &copy, true).await?;
            }
        }
        apply_routes(cx, tx, &self.service_id).await?;
        Ok((GateState { on: self.on }, undo))
    }
}

#[cfg(test)]
mod tests;
