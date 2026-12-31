use sea_orm::entity::prelude::*;

use crate::kinds::SandboxState;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sandboxes")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    pub server_id: String,
    pub image: String,
    pub internet: bool,
    pub memory_mb: i64,
    /// How long it may live after its start.
    pub minutes: i64,
    pub state: SandboxState,
    /// `gvisor`, or `container` when it shares the server's kernel. Empty until it runs.
    pub isolation: Option<String>,
    /// Only with internet.
    pub network_subnet: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ends_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// Why it ended, for people.
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
