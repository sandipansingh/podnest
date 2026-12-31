//! What `engine` found out about a domain. `web` only reads it, because looking takes time.

use std::collections::HashMap;

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Its row in `settings` is this and the ID of the domain.
const KEY: &str = "domain_check:";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What the DNS of the domain has to say, such as `A shop.com 203.0.113.7`. Empty if Podnest
    /// does not know the public address of the server.
    pub record: Option<String>,
    /// The record that shows whose the name is, such as `TXT _podnest.shop.com podnest-team=1f…`.
    /// Empty if it is there or not needed.
    pub proof: Option<String>,
    /// Since when that record is missing, in milliseconds.
    pub unproven_since: Option<i64>,
    /// What is wrong and what helps, for the person.
    pub problem: Option<String>,
    /// Whether there is a certificate for it, or none is needed.
    pub ready: bool,
    /// When it became active, in milliseconds. A certificate that takes long after this failed.
    pub active_since: Option<i64>,
    pub checked_at: i64,
    /// Whether its DNS leads to Cloudflare and nowhere else.
    #[serde(default)]
    pub cloudflare: bool,
}

/// The last checks of these domains, by ID. One that nobody looked at yet is missing.
pub async fn checks(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Check>> {
    let keys = ids.into_iter().map(key);
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    let read = |row: settings::Model| {
        let id = row.key.strip_prefix(KEY)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    Ok(rows.into_iter().filter_map(read).collect())
}

pub async fn save(tx: &WriteTx, id: &str, check: &Check) -> Result<()> {
    forget(tx, id).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(id)),
        value: Set(Some(Json(json!(check)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await
    .map(drop)
    .internal()
}

pub async fn forget(tx: &WriteTx, id: &str) -> Result<()> {
    let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key(id)));
    row.exec(&**tx).await.map(drop).internal()
}

fn key(id: &str) -> String {
    format!("{KEY}{id}")
}
