use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "members")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub team_id: String,
    pub user_id: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
    /// From then on it is as if this row were not there. Empty means that it has no end.
    pub ends_at: Option<i64>,
    /// When the team was told that the end is near.
    pub end_told_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
