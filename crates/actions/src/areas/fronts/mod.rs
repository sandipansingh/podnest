//! Several servers behind one public address, such as at home, where a router sends its ports to one
//! machine only. The visitors of a server then come through another one, its front.
//!
//! The front knows only the names. It brings the certificates and passes each request on to the
//! server's own Caddy, which still decides everything else: the login gate, the rules, the version.
//! So a deploy changes nothing at the front.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    kinds::ServerKind,
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    servers::{ONLINE, WAITING},
    spread::Key,
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, instance_team, register_action};

/// The name in the certificate of a server behind another one. It leads nowhere, so nobody else can
/// get a certificate for it.
pub const NAME: &str = "front.podnest.internal";

/// The name of the job's handler in `engine`.
pub const HANDLER: &str = "servers.front";

/// Followed by the ID of the server that is behind another one.
const KEY: &str = "server_front:";

/// How a server gets its visitors through another one.
#[derive(Clone, Debug)]
pub struct Front {
    /// The server that receives the visitors.
    pub through: String,
    /// How the two know each other.
    pub key: Key,
}

fn key(server_id: &str) -> String {
    format!("{KEY}{server_id}")
}

/// Which servers are behind which, by their IDs. Without those whose front or who themselves are
/// gone: they receive their visitors on their own again.
pub async fn all(db: &impl ConnectionTrait) -> Result<BTreeMap<String, String>> {
    Ok(rows(db).await?.into_iter().map(|(id, (through, _))| (id, through)).collect())
}

/// The front of a server, if it has one.
pub async fn of(cx: &Cx, server_id: &str) -> Result<Option<Front>> {
    opened(cx, rows(cx.db.read()).await?.remove(server_id), server_id)
}

/// The servers that get their visitors through this one.
pub async fn behind(cx: &Cx, server_id: &str) -> Result<BTreeMap<String, Front>> {
    let mut found = BTreeMap::new();
    for (id, row) in rows(cx.db.read()).await? {
        if row.0 == server_id
            && let Some(front) = opened(cx, Some(row), &id)?
        {
            found.insert(id, front);
        }
    }
    Ok(found)
}

fn opened(cx: &Cx, row: Option<(String, String)>, server_id: &str) -> Result<Option<Front>> {
    let Some((through, sealed)) = row else { return Ok(None) };
    let key = cx.secrets.open(&sealed, &key(server_id))?;
    Ok(Some(Front { through, key: serde_json::from_slice(&key).internal()? }))
}

/// By the ID of the server: its front, and the sealed key.
async fn rows(db: &impl ConnectionTrait) -> Result<BTreeMap<String, (String, String)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut found = BTreeMap::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(Json(value))) = (row.key.strip_prefix(KEY), &row.value) else {
            continue;
        };
        let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
        found.insert(id.to_owned(), (text("through"), text("sealed")));
    }
    if found.is_empty() {
        return Ok(found);
    }
    let ids = found.iter().flat_map(|(id, (through, _))| [id.clone(), through.clone()]);
    let there = servers::Entity::find().filter(servers::Column::Id.is_in(ids)).all(db).await?;
    let is_there = |id: &str| there.iter().any(|server| server.id == id);
    found.retain(|id, (through, _)| is_there(id) && is_there(through));
    Ok(found)
}

/// Why `through` cannot be the front of `server`. For a person.
pub fn cannot_be_front(
    all: &BTreeMap<String, String>,
    server: &servers::Model,
    through: &servers::Model,
) -> Option<String> {
    let (name, front) = (&server.name, &through.name);
    Some(if server.id == through.id {
        "A server cannot be its own front.".to_owned()
    } else if all.contains_key(&through.id) {
        format!("The visitors of {front} come through another server themselves. Choose that one.")
    } else if all.values().any(|other| *other == server.id) {
        format!("Visitors of other servers come through {name}. Change those servers first.")
    } else if server.kind == ServerKind::Local {
        "Podnest's own server receives its visitors itself.".to_owned()
    } else if through.status == WAITING || server.status == WAITING {
        "One of these servers is not set up yet.".to_owned()
    } else {
        return None;
    })
}

/// Has the visitors of a server come through another one, or takes that back.
#[derive(Serialize, Deserialize)]
pub struct SetFront {
    pub server_id: String,
    /// `None` lets the server receive its visitors itself.
    pub through: Option<String>,
}

register_action!(SetFront);

async fn find(tx: &WriteTx, id: &str) -> Result<servers::Model> {
    let server = servers::Entity::find_by_id(id).one(&**tx).await?;
    server.ok_or_else(|| Error::not_found("server"))
}

#[async_trait]
impl Action for SetFront {
    const NAME: &'static str = "servers.set_front";
    const PERMISSION: &'static str = "servers.update";
    /// The sites of a server can go away if the other one cannot reach it.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let server = find(tx, &self.server_id).await?;
        let team_id = match server.team_id {
            Some(team_id) => team_id,
            None => instance_team(&**tx).await?,
        };
        Ok(Target {
            team_id,
            project_id: None,
            environment_id: None,
            kind: "server",
            id: Some(server.id),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find(tx, &self.server_id).await?;
        let all = all(&**tx).await?;
        let before = all.get(&server.id);
        let mut warnings = Vec::new();
        if let Some(through) = &self.through {
            let front = find(tx, through).await?;
            // One of another team is not even named.
            if front.team_id.is_some() && front.team_id != server.team_id {
                return Err(Error::not_found("server"));
            }
            if let Some(why) = cannot_be_front(&all, &server, &front) {
                return Err(Error::invalid("through", why));
            }
            if server.status != ONLINE {
                return Err(Error::conflict(format!("Podnest cannot reach {} now.", server.name)));
            }
            warnings.push(format!(
                "{} must reach port 443 of {} ({}).",
                front.name,
                server.name,
                server.host.as_deref().unwrap_or_default()
            ));
            warnings.push(format!(
                "The domains of the apps on {} must lead to {}. It gets new certificates for them, so \
                 their sites can be away for some minutes.",
                server.name, front.name
            ));
        } else if before.is_some() {
            warnings.push(format!(
                "The domains of the apps on {} must lead to this server itself again. It gets new \
                 certificates for them, so their sites can be away for some minutes.",
                server.name
            ));
        }
        Ok(Change {
            before: json!({ "through": before }),
            after: json!({ "through": self.through }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = all(&**tx).await?.remove(&self.server_id);
        let name = key(&self.server_id);
        settings::Entity::delete_many().filter(settings::Column::Key.eq(&name)).exec(&**tx).await?;
        if let Some(through) = &self.through {
            // A new one each time, so that an earlier front knows nothing that still counts.
            let key = serde_json::to_vec(&Key::new(0, NAME)?).internal()?;
            let sealed = cx.secrets.seal(&key, &name)?;
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(name),
                value: Set(Some(Json(json!({ "through": through, "sealed": sealed })))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": HANDLER, "server_id": self.server_id, "before": before }),
            server_id: self.server_id.clone(),
            group_key: None,
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "server_id": self.server_id, "through": before }),
            expects: json!({ "through": self.through }),
        };
        Ok((Ref { id: self.server_id.clone() }, undo))
    }
}
