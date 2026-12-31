use sea_orm::entity::prelude::*;

use crate::kinds::CommandState;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "command_runs")]
pub struct Model {
    /// Also the name of its container.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub job_id: Option<String>,
    pub command: String,
    /// It is stopped after this time.
    pub limit_minutes: i64,
    pub state: CommandState,
    /// The number of the deploy it was made from. Empty until it starts.
    pub version: Option<i64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i64>,
    /// Why it failed, for people.
    pub message: Option<String>,
    /// The end of what the command wrote, without the values of env vars. It grows while it runs.
    pub output: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
