use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "invites")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    pub email: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
    pub token_hash: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    /// When the access ends that it gives. Empty means that it has no end.
    pub ends_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
