//! What `engine` found out about a domain. `web` only reads it, because looking takes time.

use std::collections::HashMap;

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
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
    /// Whether its DNS leads to this server now.
    #[serde(default)]
    pub leads_here: bool,
    /// Since when an active domain does not lead here, or not only here. A DNS server that does not
    /// answer changes nothing.
    #[serde(default)]
    pub away_since: Option<i64>,
    /// Since when it waits for a certificate, although its app is live.
    #[serde(default)]
    pub no_certificate_since: Option<i64>,
    /// Since when the certificate that Podnest got for it is so old that there should be a new one.
    #[serde(default)]
    pub not_renewed_since: Option<i64>,
}

/// The last checks of these domains, by ID. One that nobody looked at yet is missing.
pub async fn checks(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Check>> {
    read(db, KEY, ids).await
}

pub async fn save(tx: &WriteTx, id: &str, check: &Check) -> Result<()> {
    write(tx, KEY, id, check).await
}

pub async fn forget(tx: &WriteTx, id: &str) -> Result<()> {
    remove(tx, KEY, id).await
}

/// What `settings` holds about these domains under the prefix, by ID.
pub(super) async fn read<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    prefix: &str,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, T>> {
    let keys = ids.into_iter().map(|id| format!("{prefix}{id}"));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    Ok(by_id(prefix, rows))
}

pub(super) async fn read_all<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    prefix: &str,
) -> Result<HashMap<String, T>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(prefix));
    Ok(by_id(prefix, rows.all(db).await?))
}

fn by_id<T: DeserializeOwned>(prefix: &str, rows: Vec<settings::Model>) -> HashMap<String, T> {
    let read = |row: settings::Model| {
        let id = row.key.strip_prefix(prefix)?.to_owned();
        Some((id, serde_json::from_value(row.value?.0).ok()?))
    };
    rows.into_iter().filter_map(read).collect()
}

pub(super) async fn write(
    tx: &WriteTx,
    prefix: &str,
    id: &str,
    value: &impl Serialize,
) -> Result<()> {
    remove(tx, prefix, id).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{prefix}{id}")),
        value: Set(Some(Json(json!(value)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await
    .map(drop)
    .internal()
}

pub(super) async fn remove(tx: &WriteTx, prefix: &str, id: &str) -> Result<()> {
    let row =
        settings::Entity::delete_many().filter(settings::Column::Key.eq(format!("{prefix}{id}")));
    row.exec(&**tx).await.map(drop).internal()
}
