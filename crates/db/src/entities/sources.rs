use sea_orm::entity::prelude::*;

use crate::kinds::SourceKind;
use crate::values::Json;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sources")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub kind: SourceKind,
    pub connection_id: Option<String>,
    /// The Git address, `owner/name` for GitHub, or the image name.
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub tag_pattern: Option<String>,
    pub root_dir: String,
    pub watch_paths: Json,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
