//! Whose a name is. On an install with several teams, that a name leads to the server does not say
//! which of them it belongs to. The team shows it with a TXT record that only its owner can add.

use podnest_core::Result;
use podnest_db::{
    entities::teams,
    sea_orm::{ConnectionTrait, EntityTrait, PaginatorTrait},
};
use sha2::{Digest, Sha256};

use super::star_of;

/// How long a domain without the record stays in the list.
pub const PROOF_DAYS: i64 = 7;

/// A single team has nobody to take a name from.
pub async fn needs_proof(db: &impl ConnectionTrait) -> Result<bool> {
    Ok(teams::Entity::find().count(db).await? > 1)
}

/// Where the record belongs. One at a name above is good for all names below it.
pub fn proof_name(host: &str) -> String {
    format!("_podnest.{}", star_of(host).unwrap_or(host))
}

/// The value of the record. It is no secret: only who manages the DNS of a name can add it there.
pub fn proof_value(team_id: &str) -> String {
    let hash = Sha256::digest(format!("podnest team {team_id}"));
    let short: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    format!("podnest-team={short}")
}
