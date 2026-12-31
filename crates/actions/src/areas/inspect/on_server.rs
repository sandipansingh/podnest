//! A terminal on a server itself. It gives control of the whole server, so it is off until the
//! owner of the install switches it on for that server.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{crons::ON_SERVER, server_safety::more_on_own_server},
    instance_team, register_action,
};

/// Each server whose terminal is on has a row in `settings` with this and its ID.
const KEY: &str = "server_terminal:";

fn key(server_id: &str) -> String {
    format!("{KEY}{server_id}")
}

pub async fn is_on(db: &impl ConnectionTrait, server_id: &str) -> Result<bool> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(server_id)));
    Ok(row.one(db).await?.is_some())
}

/// Always the first team, also for a server of another one: whoever has it controls the server.
pub async fn target(db: &impl ConnectionTrait, server_id: &str) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(server_id.to_owned()),
    })
}

async fn find(db: &impl ConnectionTrait, id: &str) -> Result<servers::Model> {
    let server = servers::Entity::find_by_id(id).one(db).await?;
    server.ok_or_else(|| Error::not_found("server"))
}

/// Everything that a terminal on this server needs, also to switch it on.
pub async fn all_needs(
    db: &impl ConnectionTrait,
    server_id: &str,
) -> Result<Vec<(String, Target)>> {
    let target = target(db, server_id).await?;
    let mut needs = vec![(ON_SERVER.to_owned(), target.clone())];
    needs.extend(more_on_own_server(server_id, target));
    Ok(needs)
}

/// Whether a terminal on this server may be open now.
pub async fn check(db: &impl ConnectionTrait, id: &str) -> Result<servers::Model> {
    let server = find(db, id).await?;
    if !is_on(db, id).await? {
        return Err(Error::conflict("The terminal of this server is switched off."));
    }
    Ok(server)
}

#[derive(Debug, Serialize)]
pub struct TerminalState {
    pub on: bool,
}

/// Allows terminals on a server, or ends them.
#[derive(Serialize, Deserialize)]
pub struct SetServerTerminal {
    pub server_id: String,
    pub on: bool,
}

register_action!(SetServerTerminal);

#[async_trait]
impl Action for SetServerTerminal {
    const NAME: &'static str = "servers.terminal.set";
    const PERMISSION: &'static str = ON_SERVER;
    const RISK: Risk = Risk::Risky;
    type Output = TerminalState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        all_needs(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find(&**tx, &self.server_id).await?;
        let state = |on: bool| json!({ "name": server.name, "terminal": on });
        let warning = "Whoever may use it can do everything on this server.";
        Ok(Change {
            before: state(is_on(&**tx, &server.id).await?),
            after: state(self.on),
            warnings: if self.on { vec![warning.to_owned()] } else { Vec::new() },
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(TerminalState, Undo)> {
        let before = is_on(&**tx, &self.server_id).await?;
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq(key(&self.server_id)))
            .exec(&**tx)
            .await?;
        if self.on {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key(&self.server_id)),
                value: Set(Some(Json(json!(true)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        // Switching it on asks who it is, and an undo would get around that.
        let undo = if self.on && !before {
            Undo::Run {
                action: Self::NAME,
                args: json!({ "server_id": self.server_id, "on": false }),
                expects: json!({ "terminal": true }),
            }
        } else {
            Undo::Impossible { reason: "Switch it on again on the page of the server.".to_owned() }
        };
        Ok((TerminalState { on: self.on }, undo))
    }
}

/// Writes down that somebody opened a terminal on a server. What happens in it is not recorded.
#[derive(Serialize, Deserialize)]
pub struct OpenServerTerminal {
    pub server_id: String,
}

register_action!(OpenServerTerminal);

#[async_trait]
impl Action for OpenServerTerminal {
    const NAME: &'static str = "servers.terminal";
    const PERMISSION: &'static str = ON_SERVER;
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        all_needs(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = check(&**tx, &self.server_id).await?;
        let after = json!({ "name": server.name, "username": server.username });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "What was done in a terminal cannot be undone here.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}
