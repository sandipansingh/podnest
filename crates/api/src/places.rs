//! Which services a caller can see. For lists that go over several projects.

use std::collections::HashMap;

use podnest_actions::{Access, Target, areas::environments::Place};
use podnest_core::Result;
use podnest_db::{
    entities::{environments, projects, services},
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait,
        sea_query::SelectStatement,
    },
};

/// The environments of the caller's teams that are not in the bin.
pub struct Places(HashMap<String, Place>);

impl Places {
    pub async fn load(db: &impl ConnectionTrait, access: &Access) -> Result<Self> {
        let projects = projects::Entity::find()
            .filter(projects::Column::TeamId.is_in(access.team_ids()))
            .filter(projects::Column::DeletedAt.is_null())
            .all(db)
            .await?;
        let projects: HashMap<_, _> =
            projects.into_iter().map(|project| (project.id.clone(), project)).collect();
        let environments = environments::Entity::find()
            .filter(environments::Column::ProjectId.is_in(projects.keys()))
            .filter(environments::Column::DeletedAt.is_null())
            .all(db)
            .await?;
        let place = |environment: environments::Model| {
            let project = projects.get(&environment.project_id)?.clone();
            Some((environment.id.clone(), Place { environment, project }))
        };
        Ok(Self(environments.into_iter().filter_map(place).collect()))
    }

    /// The IDs of the environments in which the caller has `permission`.
    pub fn with(&self, access: &Access, permission: &str, kind: &'static str) -> Vec<String> {
        let allowed = |(id, place): &(&String, &Place)| {
            let target = Target { id: None, ..place.target(kind, "") };
            access.allows(permission, &target).then(|| (*id).clone())
        };
        self.0.iter().filter_map(|entry| allowed(&entry)).collect()
    }

    pub fn get(&self, environment_id: &str) -> Option<&Place> {
        self.0.get(environment_id)
    }

    /// Selects the IDs of the services in these environments, without the bin.
    pub fn services(environment_ids: Vec<String>) -> SelectStatement {
        services::Entity::find()
            .select_only()
            .column(services::Column::Id)
            .filter(services::Column::EnvironmentId.is_in(environment_ids))
            .filter(services::Column::DeletedAt.is_null())
            .into_query()
    }
}
