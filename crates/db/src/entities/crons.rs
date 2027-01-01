use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "crons")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub service_id: Option<String>,
    pub server_id: Option<String>,
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
    pub run_if_missed: bool,
    pub enabled: bool,
    /// The service inside a Compose project.
    pub part: Option<String>,
    /// Whether a run may start while the last one still goes on.
    pub overlap: bool,
    /// A run that takes longer is stopped.
    pub limit_minutes: i64,
    /// When it is due. Empty while it is switched off.
    pub next_at: Option<i64>,
    /// The user inside the container. Empty means that of the container.
    pub run_as: Option<String>,
    /// Starts the command without a shell, in a fresh copy of the container.
    pub no_shell: bool,
    /// Runs the command in a fresh copy of the container.
    pub own_copy: bool,
}

#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
