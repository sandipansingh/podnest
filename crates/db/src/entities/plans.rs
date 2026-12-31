use sea_orm::entity::prelude::*;

use crate::kinds::PlanState;
use crate::values::{Json, Sealed};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "plans")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    /// Where the change belongs. Empty means the whole team.
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub environment_id: Option<String>,
    pub environment_name: Option<String>,
    /// Such as `project`. The names are those from when the plan was made.
    pub target_type: String,
    pub target_id: Option<String>,
    pub target_name: Option<String>,
    /// What the item is a part of, such as the app of an env var.
    pub scope_name: Option<String>,
    /// Whether there is a new value that only `podnest_actions::reveal` shows.
    pub hidden_value: bool,
    /// The audit record that it takes back, if it is an undo.
    pub undo_of: Option<String>,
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
