use sea_orm::entity::prelude::*;

use crate::{
    kinds::{BackupReason, BackupState},
    values::Json,
};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "backups")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub plan_id: Option<String>,
    pub service_id: Option<String>,
    /// The one database inside a Compose project that it holds, by its name in the Compose file.
    pub part: Option<String>,
    pub store_id: String,
    pub state: BackupState,
    pub size_bytes: Option<i64>,
    /// How large the files were before they were made smaller. Empty if the backup holds them as they
    /// are, so that `size_bytes` says it.
    pub plain_bytes: Option<i64>,
    pub checksum: Option<String>,
    pub location: Option<String>,
    pub reason: BackupReason,
    pub verified_at: Option<i64>,
    pub verify_result: Option<String>,
    pub expires_at: Option<i64>,
    /// What else the database's server held, such as `the database old`. Empty if nobody asked.
    pub left_out: Option<Json>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
