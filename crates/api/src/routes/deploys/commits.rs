//! Where people can look at the commit of a deploy.

use std::collections::HashMap;

use podnest_actions::{
    Access, Cx,
    areas::connections::{read_settings, target_of},
};
use podnest_core::Result;
use podnest_db::{
    entities::{connections, sources},
    kinds::{ConnectionKind, SourceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::{
    Settings,
    git::{commit_page, is_at_public_host, public_commit_page},
};

/// The repositories of some services, by the service's ID. Nobody is asked for them.
pub struct CommitPages(HashMap<String, Repository>);

enum Repository {
    /// Without `readable`, the caller may not read the connection.
    Connected {
        provider: String,
        settings: Settings,
        name: String,
        readable: bool,
    },
    Public(String),
}

impl CommitPages {
    pub async fn load(
        cx: &Cx,
        access: &Access,
        service_ids: impl IntoIterator<Item = &str>,
    ) -> Result<Self> {
        let db = cx.db.read();
        let sources = sources::Entity::find()
            .filter(sources::Column::ServiceId.is_in(service_ids))
            .filter(sources::Column::Kind.is_in([SourceKind::Github, SourceKind::Git]))
            .all(db)
            .await?;
        let ids = sources.iter().filter_map(|source| source.connection_id.as_deref());
        let connections = connections::Entity::find()
            .filter(connections::Column::Id.is_in(ids))
            .filter(connections::Column::Kind.eq(ConnectionKind::Git))
            .all(db)
            .await?;
        // One that cannot be opened only costs the link.
        let connections: HashMap<_, _> = connections
            .iter()
            .filter_map(|row| Some((&*row.id, (row, read_settings(&cx.secrets, row).ok()?))))
            .collect();
        let of = |source: sources::Model| {
            let name = source.repo?;
            let repository = match source.connection_id {
                Some(id) => {
                    let (row, settings) = connections.get(&*id)?;
                    let (provider, settings) = (row.provider.clone(), settings.clone());
                    let target = target_of(&row.team_id, &row.id);
                    let readable = access.allows("connections.read", &target);
                    Repository::Connected { provider, settings, name, readable }
                }
                None if source.kind == SourceKind::Github => {
                    let (provider, settings) = ("github".to_owned(), Settings::default());
                    Repository::Connected { provider, settings, name, readable: true }
                }
                None => Repository::Public(name),
            };
            Some((source.service_id, repository))
        };
        Ok(Self(sources.into_iter().filter_map(of).collect()))
    }

    /// `None` for a repository whose host is not known, such as one with a deploy key, and for an own
    /// Git server if the caller may not read its connection.
    pub fn of(&self, service_id: &str, commit: &str) -> Option<String> {
        match self.0.get(service_id)? {
            Repository::Connected { provider, settings, name, readable } => {
                commit_page(provider, settings, name, commit)
                    .filter(|page| *readable || is_at_public_host(page))
            }
            Repository::Public(address) => public_commit_page(address, commit),
        }
    }
}
