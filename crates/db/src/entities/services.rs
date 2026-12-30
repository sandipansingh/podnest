use sea_orm::entity::prelude::*;

use crate::kinds::ServiceKind;
use crate::values::Json;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "services")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub environment_id: String,
    pub server_id: String,
    pub kind: ServiceKind,
    pub name: String,
    pub slug: String,
    pub settings: Json,
    /// The deploy visitors see.
    pub live_deploy_id: Option<String>,
    pub auto_deploy_paused_at: Option<i64>,
    /// The version of the one-click service that is installed.
    pub version: Option<String>,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
