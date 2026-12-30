use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "request_logs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub deploy_id: Option<String>,
    pub at: i64,
    pub method: String,
    /// The visitor's full IP address is not stored.
    pub path: String,
    pub status: i64,
    pub duration_ms: i64,
    pub bytes: i64,
    pub country: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
