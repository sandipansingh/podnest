//! Reads the env vars that a deploy takes from secret stores, such as Vault.
//!
//! What was read is saved with the deploy, sealed like all its env vars. So going back to it, a
//! restart and a repair work without the store.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_actions::areas::{
    connections::{self, find_in_team},
    deploys::{RUNNING, open_env, seal_env},
    env_vars::{FromStore, check_value},
    services::Found,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::deploys,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_integrations::secret_stores::SecretStore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{find, until};
use crate::Engine;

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
    let mut wanted = BTreeMap::new();
    for (name, value) in &env {
        if let Some(store) = &value.store {
            let key = (store.connection_id.clone(), store.path.clone());
            wanted.entry(key).or_insert_with(|| (name.clone(), store.clone()));
        }
    }
    if wanted.is_empty() {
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

    let sealed = seal_env(&engine.cx, &row.id, &env)?;
    let tx = engine.cx.db.begin_write().await?;
    deploys::Entity::update_many()
        .col_expr(deploys::Column::EnvSealed, Expr::value(sealed))
        .filter(deploys::Column::Id.eq(&row.id))
        .filter(deploys::Column::State.is_in(RUNNING))
        .exec(&*tx)
        .await?;
    tx.commit().await?;
    find(engine, &row.id).await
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
