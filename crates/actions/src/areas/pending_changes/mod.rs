//! What is saved for an app or a Compose project, but not in the version that visitors see.
//!
//! The row of a deploy does not say what was saved when it began: `engine` writes the port it found
//! and the settings of the file in the repository over it, and values over the places of secret
//! stores. So this keeps its own copy, sealed, without any value of an env var.
//!
//! It only reads. An answer names what changed, and never holds a secret.

mod kept;
#[cfg(test)]
mod tests;
mod who;

use std::collections::{BTreeMap, BTreeSet};

use podnest_core::{Error, Result};
use podnest_db::{
    entities::deploys,
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Cx,
    areas::{
        deploy_times::held,
        deploys::{DeployEnv, EnvValue, RUNNING, current_env, open_env},
        services::{AppSettings, Found},
    },
};

use kept::Asked;
pub(crate) use kept::remember;
pub use kept::{Storage, save_storage, storage_now};
pub use who::By;

/// These count from the moment they are saved.
const AT_ONCE: [&str; 4] = ["undo_on_errors", "stop_first", "newest_build_only", "deploy_by_hand"];
/// Too long to show in a list.
const LONG: [&str; 1] = ["patch"];
/// These hold a sealed text, because it can hold passwords. They only show that they changed.
const SEALED: [&str; 1] = ["dockerfile"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingKind {
    /// A setting of the app or project, by its name in `settings`. `docker.user` is `user` in
    /// `docker`
    Setting,
    /// Where the code comes from: `kind`, `repo`, `branch`, `tag_pattern` or `root_dir`
    Source,
    EnvVar,
    /// A volume, a config file or a folder of the server, by its name
    Volume,
    /// The Compose file, or the files next to it
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingChangeKind {
    Added,
    Changed,
    Removed,
}

/// One thing that is saved and not live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub kind: PendingKind,
    pub name: String,
    pub change: PendingChangeKind,
    /// Empty if there was nothing, or if it is not shown.
    pub before: Option<Value>,
    pub after: Option<Value>,
    /// Its values are never shown.
    pub secret: bool,
    /// Who changed it last, if the audit log says it.
    pub by: Option<By>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AllPending {
    /// The version it is compared with. Without one, there is nothing to compare.
    pub live_deploy_id: Option<String>,
    pub changes: Vec<Pending>,
    /// Env vars that a secret store holds. Podnest cannot tell whether a value changed there.
    pub not_compared: Vec<String>,
    /// Whether everything could be compared. A version from before Podnest kept its settings only
    /// says which env vars it has.
    pub complete: bool,
    /// Whether a deploy that is not over has all of these changes.
    pub on_its_way: bool,
    /// Why only a new build brings all of them to visitors. Empty if the live version can have them
    /// without one, see `ApplyEnv`.
    pub needs_build: Option<&'static str>,
}

/// What is saved for a service now.
struct Now {
    asked: Asked,
    env: DeployEnv,
    storage: Storage,
}

/// Compares what is saved with the live version.
pub async fn find(cx: &Cx, db: &impl ConnectionTrait, found: &Found) -> Result<AllPending> {
    let service = &found.service;
    if !matches!(service.kind, ServiceKind::App | ServiceKind::Compose) {
        return Err(Error::conflict("Only apps and Compose projects have changes that wait."));
    }
    let Some(live) = &service.live_deploy_id else { return Ok(AllPending::default()) };
    let live = deploys::Entity::find_by_id(live).one(db).await?;
    let live = live.ok_or_else(|| Error::not_found("deploy"))?;

    let env = current_env(cx, db, found).await?;
    let asked = Asked::now(cx, db, found, &env).await?;
    let now = Now { asked, env, storage: storage_now(cx, db, found).await? };

    let asked = kept::asked(cx, db, &live).await?;
    let mut changes = compare(cx, &live, asked.as_ref(), &now)?;
    let storage = kept::storage(cx, db, &live).await?;
    if let Some(storage) = &storage {
        changes.extend(storage.compare(&now.storage));
    }
    // A project has no volumes of its own here.
    let complete = asked.is_some() && (storage.is_some() || service.kind != ServiceKind::App);
    let needs_build = needs_build(cx, &live, complete, &changes, &now)?;
    let on_its_way = !changes.is_empty() && has_all(cx, db, &service.id, &now).await?;
    who::add(db, found, &now, asked.as_ref(), storage.as_ref(), &mut changes).await?;
    let from_store = |value: &&EnvValue| value.store.is_some();
    let not_compared = now.env.iter().filter(|(_, value)| from_store(value));
    let named: BTreeSet<&String> =
        changes.iter().filter(|one| one.kind == PendingKind::EnvVar).map(|one| &one.name).collect();
    Ok(AllPending {
        not_compared: not_compared
            .map(|(name, _)| name)
            .filter(|name| !named.contains(name))
            .cloned()
            .collect(),
        live_deploy_id: Some(live.id),
        complete,
        changes,
        on_its_way,
        needs_build,
    })
}

fn needs_build(
    cx: &Cx,
    live: &deploys::Model,
    complete: bool,
    changes: &[Pending],
    now: &Now,
) -> Result<Option<&'static str>> {
    if changes.is_empty() {
        return Ok(Some("No env var has changed since the live version."));
    }
    if changes.iter().any(|change| change.kind != PendingKind::EnvVar) {
        return Ok(Some("Not only env vars have changed. Deploy the app instead."));
    }
    if !complete || live.image.is_none() {
        return Ok(Some("The live version is too old for this. Deploy the app instead."));
    }
    // Nobody kept which port the image names, and it counts again without this one.
    if changes.iter().any(|change| change.name == "PORT") {
        return Ok(Some("The port of the app has changed. Deploy the app instead."));
    }
    let had = open_env(cx, live)?;
    let in_build = |env: &DeployEnv, name: &str| env.get(name).is_some_and(|one| one.build_time);
    let built_in = |one: &Pending| in_build(&had, &one.name) || in_build(&now.env, &one.name);
    Ok(changes
        .iter()
        .any(built_in)
        .then_some("The build uses an env var that has changed. Deploy the app instead."))
}

/// Whether the newest deploy is not over and began with everything that is saved now. It takes the
/// volumes when it starts.
async fn has_all(cx: &Cx, db: &impl ConnectionTrait, service_id: &str, now: &Now) -> Result<bool> {
    let newest = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    let Some(newest) = newest.filter(|deploy| RUNNING.contains(&deploy.state)) else {
        return Ok(false);
    };
    // One that waits for its time takes everything when it starts.
    if held(db, service_id).await?.is_some_and(|held| held.deploy_id == newest.id) {
        return Ok(true);
    }
    let asked = kept::asked(cx, db, &newest).await?;
    Ok(asked.is_some() && compare(cx, &newest, asked.as_ref(), now)?.is_empty())
}

/// What a deploy does not have, without its volumes.
fn compare(
    cx: &Cx,
    deploy: &deploys::Model,
    asked: Option<&Asked>,
    now: &Now,
) -> Result<Vec<Pending>> {
    let mut changes = Vec::new();
    if let Some(asked) = asked {
        changes.extend(asked.compare(&now.asked));
    }
    // One without them did not get its env vars from Podnest.
    if deploy.env_sealed.is_some() {
        let had = open_env(cx, deploy)?;
        changes.extend(compare_env(&had, asked, now));
    }
    Ok(changes)
}

fn compare_env(had: &DeployEnv, asked: Option<&Asked>, now: &Now) -> Vec<Pending> {
    let names: BTreeSet<&String> = had.keys().chain(now.env.keys()).collect();
    let mut changes = Vec::new();
    for name in names {
        let (old, new) = (had.get(name), now.env.get(name));
        let change = match (old, new) {
            (None, _) => PendingChangeKind::Added,
            (_, None) => PendingChangeKind::Removed,
            (Some(old), Some(new)) => {
                let place = now.asked.place(name);
                let same = match (asked, place) {
                    (Some(asked), place) if place.is_some() || asked.place(name).is_some() => {
                        asked.place(name) == place
                    }
                    // Nobody kept where that version had it from.
                    (None, Some(_)) => true,
                    _ => old.typed() == new.typed(),
                };
                if same && old.build_time == new.build_time {
                    continue;
                }
                PendingChangeKind::Changed
            }
        };
        // Somebody may have made it secret because its value was seen.
        let is_secret = |value: &EnvValue| value.secret;
        let secret = old.is_some_and(is_secret) || new.is_some_and(is_secret);
        let from_elsewhere = now.asked.place(name).is_some()
            || asked.is_some_and(|asked| asked.place(name).is_some());
        let shown = |value: Option<&EnvValue>| {
            value.filter(|_| !secret && !from_elsewhere).map(|value| json!(value.typed().expose()))
        };
        let (before, after) = (shown(old), shown(new));
        changes.push(Pending {
            kind: PendingKind::EnvVar,
            name: name.clone(),
            change,
            before,
            after,
            secret,
            by: None,
        });
    }
    changes
}

/// The settings by name, each with its default if nobody chose it. So a setting that is new in
/// Podnest is no change. Empty if this Podnest does not understand them.
fn settings_by_name(settings: &Value) -> Option<BTreeMap<String, Value>> {
    let read = json!(AppSettings::read(settings).ok()?);
    let mut all = BTreeMap::new();
    for (name, value) in read.as_object()? {
        if name == "docker" {
            for (name, value) in value.as_object()? {
                all.insert(format!("docker.{name}"), value.clone());
            }
        } else if !AT_ONCE.contains(&&**name) {
            all.insert(name.clone(), value.clone());
        }
    }
    Some(all)
}

/// The names whose values are not the same.
fn differences(
    kind: PendingKind,
    old: &BTreeMap<String, Value>,
    new: &BTreeMap<String, Value>,
) -> Vec<Pending> {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let value = |all: &BTreeMap<String, Value>, name: &String| {
        all.get(name).filter(|value| !value.is_null()).cloned()
    };
    let mut changes = Vec::new();
    for name in names {
        let (before, after) = (value(old, name), value(new, name));
        if before == after {
            continue;
        }
        let change = match (&before, &after) {
            (None, _) => PendingChangeKind::Added,
            (_, None) => PendingChangeKind::Removed,
            _ => PendingChangeKind::Changed,
        };
        let secret = kind == PendingKind::Setting && SEALED.contains(&&**name);
        let show = !secret && !LONG.contains(&&**name);
        changes.push(Pending {
            kind,
            name: name.clone(),
            change,
            before: before.filter(|_| show),
            after: after.filter(|_| show),
            secret,
            by: None,
        });
    }
    changes
}
