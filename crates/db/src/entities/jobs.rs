use sea_orm::entity::prelude::*;

use crate::kinds::{JobKind, JobState};
use crate::values::Json;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub kind: JobKind,
    pub payload: Json,
    pub server_id: String,
    /// Jobs with the same key run one after the other.
    pub group_key: Option<String>,
    pub state: JobState,
    pub tries: i64,
    pub worker: Option<String>,
    pub run_at: i64,
    pub claimed_at: Option<i64>,
    pub heartbeat_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
