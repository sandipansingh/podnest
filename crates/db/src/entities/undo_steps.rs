use sea_orm::entity::prelude::*;

use crate::values::Sealed;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "undo_steps")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub audit_event_id: String,
    pub action: Option<String>,
    pub args_sealed: Option<Sealed>,
    pub expects_sealed: Option<Sealed>,
    pub undone_by_event_id: Option<String>,
    pub impossible_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
