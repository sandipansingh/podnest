use sea_orm::entity::prelude::*;

use crate::kinds::ScopeType;
use crate::values::Sealed;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "env_vars")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub name: String,
    pub value_sealed: Sealed,
    pub secret: bool,
    pub build_time: bool,
    /// The secret store that has the value. Then `value_sealed` holds an empty text.
    pub connection_id: Option<String>,
    /// Where the value is in that store.
    pub store_path: Option<String>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
