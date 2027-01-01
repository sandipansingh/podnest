use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "usage_samples")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: Option<String>,
    pub server_id: Option<String>,
    pub at: i64,
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    pub net_in: i64,
    pub net_out: i64,
    /// What the server has: 1000 for each core. Empty for a service, and in samples from before
    /// this was saved.
    pub cpu_total_milli: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub disk_total_bytes: Option<i64>,
    /// The part of the disk that a server uses as memory. Empty like the ones above.
    pub swap_bytes: Option<i64>,
    pub swap_total_bytes: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
