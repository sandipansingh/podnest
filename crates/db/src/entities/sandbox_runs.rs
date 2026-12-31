use sea_orm::entity::prelude::*;

use crate::kinds::{SandboxRunKind, SandboxRunState};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sandbox_runs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub sandbox_id: String,
    pub kind: SandboxRunKind,
    /// The command, or the path of the file.
    pub what: String,
    /// What to write into the file, as base64. Emptied when it is done.
    pub input: Option<String>,
    /// It is stopped after this time.
    pub seconds: i64,
    pub state: SandboxRunState,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i64>,
    /// Why it failed, for people.
    pub message: Option<String>,
    /// The end of what the command wrote, or the file.
    pub output: Option<String>,
    /// Whether `output` is base64, for a file that is not text.
    pub is_base64: bool,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
