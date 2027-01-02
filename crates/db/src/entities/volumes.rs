use sea_orm::entity::prelude::*;

use crate::kinds::VolumeKind;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "volumes")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: String,
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    /// For the kind `Database`, the ID of the database's service. For `Folder`, where it is on the
    /// server. For the volume of an app, who owns its files, such as `1000:1000`. For the volume of a
    /// database, the content of a small file next to the data, which shows that the data is still
    /// there.
    pub marker_id: Option<String>,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
