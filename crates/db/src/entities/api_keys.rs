use sea_orm::entity::prelude::*;

use crate::values::Json;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "api_keys")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    /// Empty for a key of the team. It can do what `permissions` says and depends on no person.
    pub user_id: Option<String>,
    pub name: String,
    pub token_hash: String,
    pub permissions: Json,
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    /// Made for an AI. Its risky changes wait until a person approves them.
    pub for_ai: bool,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
