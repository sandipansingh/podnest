//! Apps in the server's own network instead of one of Docker's (host network).
//!
//! Such an app opens its ports on the server itself, and sees everything that the server sees: also
//! what listens only on 127.0.0.1, and the apps and databases of every team. So it is off for each
//! app until somebody with a permission of the first team switches it on, and only apps of the first
//! team can have it. Whoever changes the code of such an app needs the same permission.
//!
//! Only versions that were made after the switch get it. An older one runs as before.

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    kinds::{EnvironmentKind, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        deploys::restart_later,
        moves::is_moving,
        ports,
        services::{AppSettings, Found, Reach, SourceSpec, most_copies},
        spread::copies_of,
    },
    instance_team, register_action,
};

/// What somebody needs to switch it on, and to change what runs in such an app.
pub const PERMISSION: &str = "servers.host_network";

/// In `settings`, followed by the ID of the service. The value is an ID that says since when. It is
/// not in `services.settings`, so that a copy or a preview of an app does not get it too.
const SINCE: &str = "host_network:";

/// Since when an app has it: an ID that is made when it is switched on.
pub async fn since(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<String>> {
    Ok(saved(db, service_id).await?.and_then(|value| value.as_str().map(str::to_owned)))
}

pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(since(db, service_id).await?.is_some())
}

/// Whether a container of the app can be in the server's network. That is so for a while after it was
/// switched off, until `engine` has looked and called `left`. Whoever could change or enter the app
/// without the permission meanwhile would still get there.
pub async fn may_be_there(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(saved(db, service_id).await?.is_some())
}

/// What is saved instead of an ID while the last containers leave.
fn leaving() -> Value {
    json!({ "leaving": true })
}

async fn saved(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{SINCE}{service_id}")))
        .one(db)
        .await?;
    Ok(row.and_then(|row| row.value).map(|value| value.0))
}

/// The apps that were switched off, and that `engine` did not look at yet.
pub async fn all_leaving(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(SINCE));
    let rows = rows.all(db).await?.into_iter();
    let gone = rows.filter(|row| row.value.as_ref().is_some_and(|value| value.0 == leaving()));
    Ok(gone.filter_map(|row| row.key.strip_prefix(SINCE).map(str::to_owned)).collect())
}

/// Only for `engine`, once no container of the app is in the server's network any more.
pub async fn left(tx: &WriteTx, service_id: &str) -> Result<()> {
    // Somebody may have switched it on again.
    if saved(&**tx, service_id).await? == Some(leaving()) {
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq(format!("{SINCE}{service_id}")))
            .exec(&**tx)
            .await?;
    }
    Ok(())
}

/// Whether this version runs in the server's network. Nobody with the permission agreed to the code
/// of one that is older than the switch.
pub async fn has_version(
    db: &impl ConnectionTrait,
    service_id: &str,
    deploy_id: &str,
) -> Result<bool> {
    let since = since(db, service_id).await?;
    Ok(since.is_some_and(|since| created_at_ms(deploy_id) > created_at_ms(&since)))
}

/// What somebody needs to change what runs in an app that has it, or to run something there.
pub(in crate::areas) async fn needs_beside(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Vec<(String, Target)>> {
    if may_be_there(db, service_id).await? { needs(db).await } else { Ok(Vec::new()) }
}

async fn needs(db: &impl ConnectionTrait) -> Result<Vec<(String, Target)>> {
    let team_id = instance_team(db).await?;
    let target =
        Target { team_id, project_id: None, environment_id: None, kind: "server", id: None };
    Ok(vec![(PERMISSION.to_owned(), target)])
}

/// Whether this app may have it at all. `engine` asks again before each start.
pub async fn check_app(db: &impl ConnectionTrait, app: &Found) -> Result<()> {
    if app.service.kind != ServiceKind::App {
        return Err(Error::conflict("Only an app can use the server's own network."));
    }
    // A preview can hold a stranger's code.
    if app.place.environment.kind == EnvironmentKind::Preview {
        return Err(Error::conflict("A preview cannot use the server's own network."));
    }
    let first = instance_team(db).await?;
    let server = servers::Entity::find_by_id(&app.service.server_id).one(db).await?;
    let server = server.ok_or_else(|| Error::not_found("server"))?;
    if app.place.project.team_id != first || server.team_id.is_some_and(|owner| owner != first) {
        return Err(Error::conflict(
            "Only apps of the first team, on its own servers, can use the server's own network.",
        ));
    }
    Ok(())
}

/// What the settings of such an app, or of one of its versions, have to be.
pub fn check_settings(settings: &Value) -> Result<()> {
    let app = AppSettings::read(settings)?;
    let wrong = |message: &str| Err(Error::conflict(message));
    if app.reach != Reach::Nobody {
        return wrong(
            "An app in the server's own network has no address of Podnest. Set \"Who can open it\" \
             to \"Nobody, it works in the background\" first.",
        );
    }
    if !app.stop_first {
        return wrong(
            "Two versions of an app in the server's own network would want the same port. Switch on \
             \"Stop the old version first\" first.",
        );
    }
    if most_copies(settings) > 1 {
        return wrong("An app in the server's own network can only have one copy.");
    }
    if !app.docker.sysctls.is_empty() {
        return wrong(
            "An app in the server's own network cannot change network settings, because they would \
             count for the whole server. Take the sysctls out of its Docker options first.",
        );
    }
    if app.docker.keep_rights.iter().any(|right| right == "NET_BIND_SERVICE") {
        return wrong(
            "An app in the server's own network cannot keep the right NET_BIND_SERVICE, because it \
             could take the ports of all websites.",
        );
    }
    Ok(())
}

/// For a change that such an app cannot have.
pub(in crate::areas) async fn refuse(
    db: &impl ConnectionTrait,
    service_id: &str,
    message: &str,
) -> Result<()> {
    if may_be_there(db, service_id).await? { Err(Error::conflict(message)) } else { Ok(()) }
}

/// Lets an app use the server's own network, or takes it away.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeHostNetwork {
    pub service_id: String,
    pub on: bool,
}

register_action!(ChangeHostNetwork);

/// So that a person sees what was saved before they say yes.
fn describe_source(source: &SourceSpec) -> String {
    let Some(repo) = &source.repo else {
        return "the files or the Dockerfile that were sent to Podnest".to_owned();
    };
    match &source.branch {
        Some(branch) => format!("{repo}, branch {branch}"),
        None => repo.clone(),
    }
}

fn describe(on: bool) -> Value {
    json!({ "host_network": on })
}

#[async_trait]
impl Action for ChangeHostNetwork {
    const NAME: &'static str = "host_network.change";
    const PERMISSION: &'static str = "services.update";
    /// The app's code reaches what only the server itself can reach.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// Everybody who may change the app may take it away.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        if self.on { needs(&**tx).await } else { Ok(Vec::new()) }
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        let id = &self.service_id;
        let before = is_on(&**tx, id).await?;
        let mut warnings = Vec::new();
        if self.on && !before {
            check_app(&**tx, &app).await?;
            check_settings(&app.service.settings.0)?;
            if is_moving(&**tx, id).await? {
                return Err(Error::conflict(
                    "This app is moving to another server. Try again then.",
                ));
            }
            if !ports::of(&**tx, id).await?.is_empty() {
                return Err(Error::conflict(
                    "In the server's own network, an app opens its ports by itself. Remove the \
                     ports of the app first.",
                ));
            }
            if !copies_of(&**tx, id).await?.is_empty() {
                return Err(Error::conflict(
                    "This app runs on several servers. Take it back to one server first.",
                ));
            }
            if let Some(source) = SourceSpec::find(&**tx, id).await? {
                warnings
                    .push(format!("The next deploy runs this code: {}.", describe_source(&source)));
            }
            warnings.extend([
                "The app can then reach everything that the server itself can reach: the apps and \
                 databases of all teams, and programs that listen only on 127.0.0.1. Podnest's \
                 rules for the network of apps do not hold for it.",
                "Everyone who can deploy this app, push to its repository, change its env vars or \
                 use its deploy hooks can use that too. Its saved jobs run there as well.",
                "Every port that the app opens is open on the server, without HTTPS. Only a \
                 firewall of the server or of its provider can close it.",
                "The app and the other apps of its environment do not find each other by name any \
                 more.",
                "Each new version makes a short pause when it goes live, because two versions \
                 cannot have the same port.",
                "It counts from the next deploy on. Older versions do not get it.",
            ]
            .map(str::to_owned));
        } else if !self.on && before {
            warnings.push("A running app restarts now, in the network of its environment.".into());
            warnings.push("Commands that run in a copy of the app end.".into());
        }
        Ok(Change { before: describe(before), after: describe(self.on), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        let before = is_on(&**tx, &self.service_id).await?;
        if self.on != before {
            // Made now and not when somebody asked: a version from before the yes never gets it.
            let value = if self.on { json!(new_id("net")) } else { leaving() };
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(format!("{SINCE}{}", self.service_id)),
                value: Set(Some(Json(value))),
                ..Default::default()
            })
            .on_conflict(
                OnConflict::column(settings::Column::Key)
                    .update_column(settings::Column::Value)
                    .to_owned(),
            )
            .exec_without_returning(&**tx)
            .await?;
        }
        if !self.on && before {
            restart_later(cx, tx, &app.service).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: describe(self.on),
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}
