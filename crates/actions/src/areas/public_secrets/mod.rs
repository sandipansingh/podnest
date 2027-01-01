//! Apps whose public pages Podnest searches for their own secrets, once for each version that goes
//! live. Off until somebody switches it on for an app.
//!
//! `podnest_engine::public_secrets` does the search. What it found is saved here: the name of the
//! env var and the file, never the value or a part of it.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{services, settings},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::services::{Found, Reach},
    register_action,
};

/// Each app where it is on has a row in `settings` with this and the ID of the service.
const KEY: &str = "public_secrets:";
/// What was found in such an app.
const SEEN: &str = "public_secrets_seen:";

/// So often a version that gives no page is asked.
pub const TRIES: u32 = 3;

/// What was found in the live version of an app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub deploy_id: String,
    pub at_ms: i64,
    /// How often its page was asked for in vain.
    pub tries: u32,
    /// How many files were searched. None if the page was not there.
    pub files: u32,
    /// How many were named by the page, but not searched, or only their start.
    pub left_out: u32,
    /// How many secret env vars were not searched for, because there are too many.
    #[serde(default)]
    pub env_vars_left_out: u32,
    pub leaks: Vec<Leak>,
}

/// A value that visitors can read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Leak {
    /// The name of the env var.
    pub name: String,
    /// Where in the site, such as `/assets/app.js`. Never one that has a secret in it.
    pub path: String,
}

impl Seen {
    /// Whether this version needs no other look.
    pub fn is_done(&self, deploy_id: &str) -> bool {
        self.deploy_id == deploy_id && (self.files > 0 || self.tries >= TRIES)
    }
}

/// The apps where it is on.
pub async fn all_on(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

pub async fn is_on(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(get(db, KEY, service_id).await?.is_some())
}

/// Why it does nothing for an app.
pub fn blocker(service: &services::Model) -> Option<&'static str> {
    (Reach::of(service) != Reach::Public)
        .then_some("Visitors cannot open this app, so it has no public pages.")
}

pub async fn all_seen(db: &impl ConnectionTrait) -> Result<HashMap<String, Seen>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(SEEN));
    let one = |row: settings::Model| {
        let id = row.key.strip_prefix(SEEN)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    Ok(rows.all(db).await?.into_iter().filter_map(one).collect())
}

pub async fn seen(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Seen>> {
    let Some(value) = get(db, SEEN, service_id).await? else { return Ok(None) };
    serde_json::from_value(value).internal().map(Some)
}

/// Only for `engine`. A search takes a while, so it saves nothing and says no if the app has another
/// version by now, or somebody switched this off.
pub async fn save_seen(tx: &WriteTx, service_id: &str, seen: &Seen) -> Result<bool> {
    let service = services::Entity::find_by_id(service_id).one(&**tx).await?;
    let is_live = service.is_some_and(|row| row.live_deploy_id.as_ref() == Some(&seen.deploy_id));
    if !is_live || !is_on(&**tx, service_id).await? {
        return Ok(false);
    }
    put(tx, SEEN, service_id, Some(serde_json::to_value(seen).internal()?)).await?;
    Ok(true)
}

/// For a service that is gone for good, so there is nobody to ask or to tell.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    put(tx, KEY, service_id, None).await?;
    put(tx, SEEN, service_id, None).await
}

async fn get(db: &impl ConnectionTrait, place: &str, id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    Ok(row.one(db).await?.and_then(|row| row.value).map(|value| value.0))
}

async fn put(tx: &WriteTx, place: &str, id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{place}{id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if let Some(value) = value {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(value))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct PublicSecretsState {
    pub on: bool,
}

/// Lets Podnest search the public pages of an app for its secrets, or stops that.
#[derive(Serialize, Deserialize)]
pub struct SetPublicSecrets {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetPublicSecrets);

#[async_trait]
impl Action for SetPublicSecrets {
    const NAME: &'static str = "public_secrets.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = PublicSecretsState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::not_found("app"));
        }
        if let Some(why) = blocker(&service).filter(|_| self.on) {
            return Err(Error::conflict(why));
        }
        Ok(Change {
            before: json!({ "on": is_on(&**tx, &service.id).await? }),
            after: json!({ "on": self.on }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(PublicSecretsState, Undo)> {
        let before = is_on(&**tx, &self.service_id).await?;
        if before != self.on {
            put(tx, KEY, &self.service_id, self.on.then(|| json!(true))).await?;
            // So that switching it on searches at once, and nothing old is shown.
            put(tx, SEEN, &self.service_id, None).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: json!({ "on": self.on }),
        };
        Ok((PublicSecretsState { on: self.on }, undo))
    }
}

#[cfg(test)]
mod tests;
