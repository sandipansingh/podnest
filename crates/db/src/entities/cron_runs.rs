use sea_orm::entity::prelude::*;

use crate::kinds::{CronReason, CronState};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "cron_runs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub cron_id: String,
    /// Empty if it was skipped.
    pub job_id: Option<String>,
    pub reason: CronReason,
    pub state: CronState,
    /// The time of the schedule, or when a person asked for it.
    pub due_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i64>,
    /// Why it was skipped or failed, for people.
    pub message: Option<String>,
    /// The end of what the command wrote, without the values of env vars.
    pub output: Option<String>,
    /// What its own container may use, which counts in the limits. Empty if it has none.
    pub memory_mb: Option<i64>,
    /// Empty means no limit, if it has a container of its own.
    pub cpu_milli: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
