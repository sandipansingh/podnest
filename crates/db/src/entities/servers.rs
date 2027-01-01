use sea_orm::entity::prelude::*;

use crate::kinds::ServerKind;
use crate::values::{Json, Sealed};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "servers")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    /// Empty means every team can use it, as with the server Podnest runs on.
    pub team_id: Option<String>,
    pub name: String,
    pub kind: ServerKind,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub key_sealed: Option<Sealed>,
    pub roles: Json,
    pub builds_at_once: i64,
    /// For one build. Empty means half of the server's memory.
    pub build_memory_mb: Option<i64>,
    /// After this, a build is stopped. Empty means an hour.
    pub build_minutes: Option<i64>,
    pub status: String,
    pub last_seen_at: Option<i64>,
    /// The server that Podnest reaches this one through. Empty means directly.
    pub via_id: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
