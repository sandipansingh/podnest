//! Which repositories at a Git host the code of a service came from, by the host's own ID.
//!
//! A name can go to somebody else: after a repository or its owner was renamed or deleted, anyone may
//! take the name. `engine` remembers the ID at the first use and then takes code from no other.
//! Whoever chooses the repository anew means the one that has the name now.

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Cx;

/// Each service has a row in `settings` with this and its ID. `purge` removes it, because it ends in
/// the ID.
const KEY: &str = "repo_ids:";

/// The ID that a repository had at its first use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub connection_id: String,
    pub repo: String,
    pub id: String,
}

impl Known {
    pub fn is_at(&self, connection_id: &str, repo: &str) -> bool {
        // The hosts do not care about upper and lower case in names.
        self.connection_id == connection_id && self.repo.eq_ignore_ascii_case(repo)
    }
}

async fn all(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<Known>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{KEY}{service_id}")))
        .one(db)
        .await?;
    let value = row.and_then(|row| row.value);
    Ok(value
        .map(|value| serde_json::from_value(value.0))
        .transpose()
        .internal()?
        .unwrap_or_default())
}

async fn save(tx: &WriteTx, service_id: &str, known: &[Known]) -> Result<()> {
    let name = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&name)).exec(&**tx).await?;
    if !known.is_empty() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(name),
            value: Set(Some(Json(json!(known)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// The ID that a repository had at its first use. `None` before that.
pub async fn of(
    db: &impl ConnectionTrait,
    service_id: &str,
    connection_id: &str,
    repo: &str,
) -> Result<Option<String>> {
    let known = all(db, service_id).await?;
    Ok(known.into_iter().find(|known| known.is_at(connection_id, repo)).map(|known| known.id))
}

/// Only for `engine`, at the first use. Gives the ID that counts, which is an older one if another
/// deploy was faster.
pub async fn remember(
    cx: &Cx,
    service_id: &str,
    connection_id: &str,
    repo: &str,
    id: &str,
) -> Result<String> {
    let tx = cx.db.begin_write().await?;
    let mut known = all(&*tx, service_id).await?;
    if let Some(known) = known.iter().find(|known| known.is_at(connection_id, repo)) {
        return Ok(known.id.clone());
    }
    known.push(Known { connection_id: connection_id.into(), repo: repo.into(), id: id.into() });
    save(&tx, service_id, &known).await?;
    tx.commit().await?;
    Ok(id.to_owned())
}

/// For a copy of a service, which has the same code.
pub(crate) async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    save(tx, to, &all(&**tx, from).await?).await
}

/// The same repository has another name now.
pub(crate) async fn rename(
    tx: &WriteTx,
    service_id: &str,
    connection_id: &str,
    from: &str,
    to: &str,
) -> Result<()> {
    let mut known = all(&**tx, service_id).await?;
    let Some(at) = known.iter().position(|known| known.is_at(connection_id, from)) else {
        return Ok(());
    };
    let moved = Known { repo: to.to_owned(), ..known.remove(at) };
    known.retain(|known| !known.is_at(connection_id, to));
    known.push(moved);
    save(tx, service_id, &known).await
}

/// A person chose another repository.
pub(crate) async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    save(tx, service_id, &[]).await
}
