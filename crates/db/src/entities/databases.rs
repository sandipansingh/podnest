use sea_orm::entity::prelude::*;

use crate::values::Sealed;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "databases")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub engine: String,
    pub version: String,
    pub username: Option<String>,
    pub password_sealed: Option<Sealed>,
    /// Set while a password change runs, so that engine can finish it after a restart.
    pub next_password_sealed: Option<Sealed>,
    pub database_name: Option<String>,
    pub public_port: Option<i64>,
    pub tls: bool,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
