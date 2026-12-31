use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_plans")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    /// Empty means Podnest's own data.
    pub service_id: Option<String>,
    /// The one database inside a Compose project that it is for, by its name in the Compose file.
    pub part: Option<String>,
    pub store_id: String,
    pub schedule: String,
    pub time_zone: String,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
