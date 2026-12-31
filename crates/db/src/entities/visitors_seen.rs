use sea_orm::entity::prelude::*;

/// Who was already counted on a day. It is deleted a day later, together with the salt.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "visitors_seen")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub service_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub day: i64,
    /// A hash made with the salt of the day. It cannot be turned back into an address later.
    #[sea_orm(primary_key, auto_increment = false)]
    pub visitor: String,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
