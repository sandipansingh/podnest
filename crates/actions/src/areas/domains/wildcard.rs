//! The one certificate for all addresses of the apps domain. `engine` gets it once the first team
//! has connected the DNS account that holds the domain.

use podnest_core::{OrInternal, Result};
use podnest_db::{
    entities::settings,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};

/// Its row in `settings`. The sealed half, with the private key, belongs to `engine` alone.
pub const WILDCARD: &str = "domains.wildcard";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wildcard {
    /// Empty if there is no certificate. In milliseconds.
    pub expires_at: Option<i64>,
    /// Why the last try failed and what helps, for the person.
    pub problem: Option<String>,
    /// How many tries failed one after the other.
    pub failed: u32,
    pub next_try_at: i64,
    /// Tells the DNS accounts of the last try from new ones.
    pub tried: String,
}

/// `None` if nobody connected a DNS account yet.
pub async fn wildcard(db: &impl ConnectionTrait) -> Result<Option<Wildcard>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(WILDCARD)).one(db).await?;
    let Some(value) = row.and_then(|row| row.value) else { return Ok(None) };
    serde_json::from_value(value.0).map(Some).internal()
}
