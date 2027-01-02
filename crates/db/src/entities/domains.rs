use sea_orm::entity::prelude::*;

use crate::values::Json;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "domains")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub host: String,
    pub path: String,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub certificate_id: Option<String>,
    pub headers: Json,
    pub access_rules: Json,
    pub status: String,
    pub service: Option<String>,
    pub is_off: bool,
    pub parts: Json,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
