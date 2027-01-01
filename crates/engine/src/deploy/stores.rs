//! Reads the env vars that a deploy takes from secret stores, such as Vault, and from databases that
//! its app is connected to. Then it fills those that use others.
//!
//! What was read is saved with the deploy, sealed like all its env vars. So going back to it, a
//! restart and a repair work without the store. The address of a database is read again then,
//! because the password in an old one opens nothing.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_actions::areas::{
    connections::{self, find_in_team},
    databases::read_part,
    deploys::{DeployEnv, RUNNING, open_env, scopes, seal_env},
    env_vars::{FromDatabase, FromStore, check_value, fill_others},
    services::Found,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{deploys, env_vars},
    kinds::DeployState,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_integrations::secret_stores::SecretStore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{copies, find, until};
use crate::{Engine, previews};

const AT_ONCE: usize = 8;
/// For all of them together. Other deploys wait meanwhile.
const LONGEST: Duration = Duration::from_secs(60);

/// The deploy with all its values. One that has them already stays as it is, so a second try does
/// not ask the stores again.
pub(super) async fn fill(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    stop: &CancellationToken,
) -> Result<deploys::Model> {
    let mut env = open_env(&engine.cx, row)?;
    let filled = previews::fill_vars(engine, found, &mut env).await?;
    let mut wanted = BTreeMap::new();
    for (name, value) in &env {
        if let Some(store) = &value.store {
            let key = (store.connection_id.clone(), store.path.clone());
            wanted.entry(key).or_insert_with(|| (name.clone(), store.clone()));
        }
    }
    let connected = env.values().any(|value| value.database.is_some());
    let uses_others = env.values().any(|value| value.template.is_some());
    if wanted.is_empty() && !connected && !uses_others && !filled {
        return Ok(row.clone());
    }
    let team_id = &found.place.project.team_id;
    let read = async {
        let late = |_| Err(Error::conflict("The secret stores did not answer in time."));
        timeout(LONGEST, read(engine, team_id, wanted)).await.unwrap_or_else(late)
    };
    let values = until(stop, read).await?;
    for value in env.values_mut() {
        if let Some(store) = value.store.take() {
            value.value = values[&(store.connection_id, store.path)].clone();
        }
    }
    for (name, value) in &mut env {
        if let Some(from) = &value.database {
            let read = read_part(&engine.cx, &found.service, from).await;
            value.value = read.map_err(|error| no_database(name, error))?;
        }
    }
    fill_others(&mut env)?;
    save(engine, row, &env, &RUNNING).await
}

/// The same version with the addresses that its databases have now, before it starts again. What
/// cannot be read stays as it was: a version that ran before must not depend on more than then.
///
/// Only while the app is still connected to the database, and the password only while it still gets
/// that. Whoever took it away from the app must not find it there again after somebody goes back.
pub(crate) async fn renew(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<deploys::Model> {
    match newer_env(engine, found, row).await? {
        Some(env) => save_newer(engine, row, &env).await,
        None => Ok(row.clone()),
    }
}

/// The same before only `starting` of its containers start. While another one of them runs, nothing
/// changes: all copies of a version have the same values, and the logs of each are cleaned by them.
pub(crate) async fn renew_for(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    starting: &[String],
) -> Result<deploys::Model> {
    let host = engine.host(&found.service.server_id).await?;
    for name in copies::names(row).iter().filter(|name| !starting.contains(name)) {
        // One that crashed and is about to start again keeps its values too.
        if host.state(name).await?.is_some_and(|state| state.running || state.restarting) {
            return Ok(row.clone());
        }
    }
    renew(engine, found, row).await
}

/// Saves what `newer_env` gave.
pub(crate) async fn save_newer(
    engine: &Engine,
    row: &deploys::Model,
    env: &DeployEnv,
) -> Result<deploys::Model> {
    save(engine, row, env, &[DeployState::Ready]).await
}

/// Whether `renew` would change something.
pub(super) async fn is_outdated(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<bool> {
    Ok(newer_env(engine, found, row).await?.is_some())
}

/// The env vars with the addresses of today, or nothing if they are the same.
pub(crate) async fn newer_env(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<Option<DeployEnv>> {
    let mut env = open_env(&engine.cx, row)?;
    if env.values().all(|value| value.database.is_none()) {
        return Ok(None);
    }
    // Those of a preview belong to its environment.
    let mut places = Condition::any();
    for (scope, id) in scopes(found) {
        let place = Condition::all()
            .add(env_vars::Column::ScopeType.eq(scope))
            .add(env_vars::Column::ScopeId.eq(id));
        places = places.add(place);
    }
    let connected: Vec<FromDatabase> = env_vars::Entity::find()
        .filter(places)
        .filter(env_vars::Column::DatabaseId.is_not_null())
        .all(engine.cx.db.read())
        .await?
        .iter()
        .filter_map(FromDatabase::of)
        .collect();
    let still_gets = |from: &FromDatabase| {
        connected.iter().any(|now| {
            now.database_id == from.database_id && (now.part.is_secret() || !from.part.is_secret())
        })
    };
    let mut is_new = false;
    for (name, value) in &mut env {
        let Some(from) = value.database.as_ref().filter(|from| still_gets(from)) else { continue };
        match read_part(&engine.cx, &found.service, from).await {
            Ok(now) if now.expose() != value.value.expose() => {
                value.value = now;
                is_new = true;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!("{} keeps the old value: {}", row.id, no_database(name, error));
            }
        }
    }
    if is_new && let Err(error) = fill_others(&mut env) {
        tracing::warn!("{} keeps what uses the old values: {}", row.id, error.public_message());
    }
    Ok(is_new.then_some(env))
}

async fn save(
    engine: &Engine,
    row: &deploys::Model,
    env: &DeployEnv,
    states: &[DeployState],
) -> Result<deploys::Model> {
    let sealed = seal_env(&engine.cx, &row.id, env)?;
    let tx = engine.cx.db.begin_write().await?;
    deploys::Entity::update_many()
        .col_expr(deploys::Column::EnvSealed, Expr::value(sealed))
        .filter(deploys::Column::Id.eq(&row.id))
        .filter(deploys::Column::State.is_in(states.iter().copied()))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    find(engine, &row.id).await
}

/// Says which env var it is.
fn no_database(name: &str, error: Error) -> Error {
    if let Error::Internal(cause) = &error {
        tracing::error!("reading the address of a database: {cause:#}");
    }
    let reason = error.public_message();
    Error::conflict(format!("The env var {name} could not be read from its database. {reason}"))
}

type Key = (String, String);

async fn read(
    engine: &Engine,
    team_id: &str,
    wanted: BTreeMap<Key, (String, FromStore)>,
) -> Result<HashMap<Key, Secret>> {
    let mut stores = HashMap::new();
    for (name, from) in wanted.values() {
        if stores.contains_key(&from.connection_id) {
            continue;
        }
        let row = find_in_team(engine.cx.db.read(), team_id, &from.connection_id).await;
        let row = row.map_err(|error| match error {
            Error::NotFound { .. } => Error::conflict(format!(
                "The env var {name} comes from a secret store whose connection is gone."
            )),
            error => error,
        })?;
        let store = connections::open::<dyn SecretStore>(&engine.cx, &row).await;
        let store = store.map_err(|error| explain(name, &row.name, "", error))?;
        stores.insert(from.connection_id.clone(), (row.name, store));
    }
    let stores = &stores;
    stream::iter(wanted.into_iter().map(|(key, (name, from))| async move {
        let (connection, store) = &stores[&from.connection_id];
        let value = store.read(&from.path).await;
        let value = value.and_then(|value| check_value(&value).map(|()| value));
        Ok((key, value.map_err(|error| explain(&name, connection, &from.path, error))?))
    }))
    .buffer_unordered(AT_ONCE)
    .try_collect()
    .await
}

/// Says which env var it is, and never what a value was.
fn explain(name: &str, connection: &str, path: &str, error: Error) -> Error {
    if let Error::Internal(cause) = &error {
        tracing::error!("reading a secret from a store: {cause:#}");
    }
    let place = if path.is_empty() { String::new() } else { format!(" ({path})") };
    let reason = error.public_message();
    Error::conflict(format!(
        "The env var {name} could not be read from {connection}{place}. {reason}"
    ))
}
