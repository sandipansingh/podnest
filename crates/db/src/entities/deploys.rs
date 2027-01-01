use sea_orm::entity::prelude::*;

use crate::kinds::{DeployState, DeployTrigger};
use crate::values::{Json, Sealed};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "deploys")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub number: i64,
    pub state: DeployState,
    pub reason: Option<String>,
    /// The state it was in when it failed.
    pub failed_step: Option<DeployState>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub branch: Option<String>,
    pub image: Option<String>,
    pub url_id: String,
    /// The env vars it was built with, as sealed JSON.
    pub env_sealed: Option<Sealed>,
    /// The settings of the app at that time. `port` is the real one once the image is built.
    pub settings: Json,
    /// The names of the env vars in the example file of its code. Empty until the code was read.
    pub expected_env: Option<Json>,
    pub trigger: DeployTrigger,
    pub actor_id: Option<String>,
    pub tries: i64,
    pub schema_before: Option<String>,
    pub schema_after: Option<String>,
    pub database_backup_id: Option<String>,
    pub started_at: Option<i64>,
    pub ready_at: Option<i64>,
    pub live_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
