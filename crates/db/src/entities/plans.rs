use sea_orm::entity::prelude::*;

use crate::kinds::PlanState;
use crate::values::{Json, Sealed};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "plans")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    pub actor_type: String,
    pub actor_id: String,
    pub action: String,
    pub args_sealed: Sealed,
    pub preview: Json,
    pub state: PlanState,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub expires_at: i64,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
