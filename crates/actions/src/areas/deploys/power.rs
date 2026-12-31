//! Stop, start and restart an app, without a deploy.
//!
//! An AI may ask for these each time, but cannot get a standing permission, as with Compose projects.

use std::collections::HashSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{services, settings},
    kinds::ServiceKind,
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::switch_group;
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{backups::refuse_while_going_back, services::Found},
    register_action,
};

/// The name of the job's handler in `engine`. The payload also holds the `service_id`, and
/// `restart` if the app has to stop first.
pub const POWER: &str = "power";

/// Each app that a person stopped has a row in `settings` with this and the ID of the service. It is
/// not in `services.settings`, because other actions change those without the approval that this
/// needs.
const KEY: &str = "stopped:";

/// The apps that a person stopped.
pub async fn stopped_apps(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

pub async fn is_stopped(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    Ok(row.one(db).await?.is_some())
}

/// The warning for a new version of a stopped app.
pub(super) async fn stays_stopped(tx: &WriteTx, service_id: &str) -> Result<Vec<String>> {
    let stopped = is_stopped(&**tx, service_id).await?;
    let text = "This app is stopped. The new version is seen once someone starts the app.";
    Ok(stopped.then(|| text.to_owned()).into_iter().collect())
}

/// Only for the actions here, and for `engine` when a person chose a version of a stopped app.
pub async fn set_stopped(tx: &WriteTx, service_id: &str, stopped: bool) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if stopped {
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

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

#[derive(Serialize, Deserialize)]
pub struct StopApp {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct StartApp {
    pub id: String,
}

/// Makes the container of the live version again.
#[derive(Serialize, Deserialize)]
pub struct RestartApp {
    pub id: String,
}

/// An app with a version that visitors see.
async fn live_app(tx: &WriteTx, id: &str) -> Result<Found> {
    let found = Found::find_active(&**tx, id).await?;
    if found.service.kind != ServiceKind::App {
        return Err(Error::not_found("app"));
    }
    if found.service.live_deploy_id.is_none() {
        return Err(Error::conflict("No version of this app is live yet. Deploy it first."));
    }
    refuse_while_going_back(&**tx, id).await?;
    Ok(found)
}

async fn tell_engine(cx: &Cx, tx: &WriteTx, id: &str, restart: bool) -> Result<()> {
    let service = Found::find_active(&**tx, id).await?.service;
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({ "handler": POWER, "service_id": id, "restart": restart }),
        server_id: service.server_id,
        group_key: Some(switch_group(id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Makes the container of the live version again, for a change that must count at once. Does nothing
/// for an app without one, or one that a person stopped.
pub(crate) async fn restart_later(cx: &Cx, tx: &WriteTx, app: &services::Model) -> Result<()> {
    if app.live_deploy_id.is_none() || is_stopped(&**tx, &app.id).await? {
        return Ok(());
    }
    tell_engine(cx, tx, &app.id, true).await
}

/// Stopping and starting are the same change in two directions.
macro_rules! switch {
    ($action:ident, $name:literal, $risk:expr, $stopped:literal, $opposite:ident, $already:literal,
     $warnings:expr) => {
        register_action!($action);

        #[async_trait]
        impl Action for $action {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "services.update";
            const RISK: Risk = $risk;
            type Output = Ref;

            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                Ok(Found::find_active(&**tx, &self.id).await?.target())
            }

            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                live_app(tx, &self.id).await?;
                if is_stopped(&**tx, &self.id).await? == $stopped {
                    return Err(Error::conflict($already));
                }
                Ok(Change {
                    before: json!({ "stopped": !$stopped }),
                    after: json!({ "stopped": $stopped }),
                    warnings: $warnings,
                })
            }

            async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
                set_stopped(tx, &self.id, $stopped).await?;
                tell_engine(cx, tx, &self.id, false).await?;
                let undo = Undo::Run {
                    action: $opposite::NAME,
                    args: json!({ "id": self.id }),
                    expects: json!({ "stopped": $stopped }),
                };
                Ok((Ref { id: self.id.clone() }, undo))
            }
        }
    };
}

switch!(
    StopApp,
    "services.stop",
    Risk::Risky,
    true,
    StartApp,
    "This app is already stopped.",
    vec![
        "Visitors see that it is stopped, until someone starts it or goes back to a version."
            .into()
    ]
);
// A person stopped it, maybe for a reason, so an AI asks before it starts it again.
switch!(
    StartApp,
    "services.start",
    Risk::Risky,
    false,
    StopApp,
    "This app is not stopped.",
    Vec::new()
);

register_action!(RestartApp);

#[async_trait]
impl Action for RestartApp {
    const NAME: &'static str = "services.restart";
    const PERMISSION: &'static str = "services.restart";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        live_app(tx, &self.id).await?;
        if is_stopped(&**tx, &self.id).await? {
            return Err(Error::conflict("This app is stopped. Start it instead."));
        }
        let warnings = vec!["It does not answer for a moment.".to_owned()];
        Ok(Change { warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        tell_engine(cx, tx, &self.id, true).await?;
        let reason = "A restart cannot be undone.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
