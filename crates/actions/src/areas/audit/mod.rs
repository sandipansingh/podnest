//! Removing things for good, 7 days after they went into the bin.
//!
//! Only [`empty_bin`] does this by itself. Nothing calls it yet: the engine first has to clean up
//! in Docker what [`Removed`] names, because no row says so any more afterwards.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{
        audit_events, env_vars, environments, limits, projects, service_servers, services,
        undo_steps, volumes,
    },
    kinds::VolumeKind,
    sea_orm::{
        ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait, sea_query::Expr,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Actor, Change, Cx, Outcome, Risk, Target, Undo, register_action, run};

/// How long something stays in the bin, in milliseconds.
pub const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

const GONE: &str = "It was removed for good, 7 days after it was deleted.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinKind {
    Project,
    Environment,
    Service,
    Volume,
}

impl BinKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Environment => "environment",
            Self::Service => "service",
            Self::Volume => "volume",
        }
    }
}

/// Removes one thing in the bin for good, with everything in it. Backups of it stay.
#[derive(Serialize, Deserialize)]
pub struct PurgeItem {
    pub kind: BinKind,
    pub id: String,
    /// When it went into the bin. If it was restored since, this no longer fits.
    pub deleted_at: i64,
}

register_action!(PurgeItem);

/// What is left in Docker. Everything the engine needs to know is in here.
///
/// A volume of the kind `folder` is a folder of the server's owner, so its files must stay.
#[derive(Debug, Default, Serialize)]
pub struct Removed {
    pub services: Vec<RemovedService>,
    pub volumes: Vec<RemovedVolume>,
}

#[derive(Debug, Serialize)]
pub struct RemovedService {
    pub id: String,
    pub slug: String,
    pub server_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RemovedVolume {
    pub id: String,
    pub service_id: String,
    pub name: String,
    pub kind: VolumeKind,
    pub server_ids: Vec<String>,
}

#[async_trait]
impl Action for PurgeItem {
    const NAME: &'static str = "bin.purge";
    const PERMISSION: &'static str = "bin.purge";
    const RISK: Risk = Risk::Risky;
    type Output = Removed;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.find(tx).await?.target)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let item = self.find(tx).await?;
        if item.deleted_at != Some(self.deleted_at) {
            let message = format!("This {} was restored since.", self.kind.as_str());
            return Err(Error::conflict(message));
        }
        let before = json!({
            "name": item.name,
            "services": item.services.iter().map(|row| &row.id).collect::<Vec<_>>(),
            "volumes": item.volumes.iter().map(|row| &row.id).collect::<Vec<_>>(),
        });
        let warnings = vec!["This cannot be undone.".to_owned()];
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Removed, Undo)> {
        let item = self.find(tx).await?;
        let due = cx.clock.now_ms() - KEPT_MS;
        // Asked for everything in it too, because it all goes at once.
        if item.all_deleted_at().any(|at| at.is_none_or(|at| at > due)) {
            return Err(Error::conflict(format!(
                "This {} has something in it that is in use, or in the bin for less than 7 days.",
                self.kind.as_str()
            )));
        }
        let removed = item.removed(tx).await?;
        let ids = item.ids(&self.id);

        // These name what they belong to without a link, so the database does not remove them.
        env_vars::Entity::delete_many()
            .filter(env_vars::Column::ScopeId.is_in(&ids))
            .exec(&**tx)
            .await?;
        limits::Entity::delete_many()
            .filter(limits::Column::ScopeId.is_in(&ids))
            .exec(&**tx)
            .await?;
        // The history stays, but nothing in it can be taken back now.
        let events = audit_events::Entity::find()
            .select_only()
            .column(audit_events::Column::Id)
            .filter(audit_events::Column::TargetId.is_in(&ids))
            .into_query();
        undo_steps::Entity::update_many()
            .col_expr(undo_steps::Column::ImpossibleReason, Expr::value(GONE))
            .filter(undo_steps::Column::AuditEventId.in_subquery(events))
            .filter(undo_steps::Column::UndoneByEventId.is_null())
            .filter(undo_steps::Column::ImpossibleReason.is_null())
            .exec(&**tx)
            .await?;

        // The database removes everything below it.
        match self.kind {
            BinKind::Project => projects::Entity::delete_by_id(&self.id).exec(&**tx).await?,
            BinKind::Environment => {
                environments::Entity::delete_by_id(&self.id).exec(&**tx).await?
            }
            BinKind::Service => services::Entity::delete_by_id(&self.id).exec(&**tx).await?,
            BinKind::Volume => volumes::Entity::delete_by_id(&self.id).exec(&**tx).await?,
        };
        Ok((removed, Undo::Impossible { reason: GONE.to_owned() }))
    }
}

/// Something in the bin, with everything in it.
struct Item {
    name: String,
    deleted_at: Option<i64>,
    target: Target,
    environments: Vec<environments::Model>,
    services: Vec<services::Model>,
    volumes: Vec<volumes::Model>,
}

impl PurgeItem {
    async fn find(&self, tx: &WriteTx) -> Result<Item> {
        let missing = || Error::not_found(self.kind.as_str());
        let (mut project_id, mut environment_id, mut service_id) = (None, None, None);
        let mut volume = None;
        match self.kind {
            BinKind::Project => project_id = Some(self.id.clone()),
            BinKind::Environment => environment_id = Some(self.id.clone()),
            BinKind::Service => service_id = Some(self.id.clone()),
            BinKind::Volume => {
                let row = volumes::Entity::find_by_id(&self.id).one(&**tx).await?;
                volume = Some(row.ok_or_else(missing)?);
                service_id = volume.as_ref().map(|row| row.service_id.clone());
            }
        }
        let mut service = None;
        if let Some(id) = &service_id {
            let row = services::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(missing)?;
            environment_id = Some(row.environment_id.clone());
            service = Some(row);
        }
        let mut environment = None;
        if let Some(id) = &environment_id {
            let row = environments::Entity::find_by_id(id).one(&**tx).await?;
            let row = row.ok_or_else(missing)?;
            project_id = Some(row.project_id.clone());
            environment = Some(row);
        }
        let project = projects::Entity::find_by_id(project_id.unwrap_or_default());
        let project = project.one(&**tx).await?.ok_or_else(missing)?;
        let target = Target {
            team_id: project.team_id.clone(),
            project_id: Some(project.id.clone()),
            environment_id: environment_id.clone(),
            kind: self.kind.as_str(),
            id: Some(self.id.clone()),
        };

        // From here on only what is inside it.
        let (name, deleted_at) = match (self.kind, &volume, &service, &environment) {
            (BinKind::Volume, Some(row), ..) => (row.name.clone(), row.deleted_at),
            (BinKind::Service, _, Some(row), _) => (row.name.clone(), row.deleted_at),
            (BinKind::Environment, .., Some(row)) => (row.name.clone(), row.deleted_at),
            _ => (project.name.clone(), project.deleted_at),
        };
        let environments = match self.kind {
            BinKind::Project => {
                environments::Entity::find()
                    .filter(environments::Column::ProjectId.eq(&self.id))
                    .all(&**tx)
                    .await?
            }
            BinKind::Environment => environment.into_iter().collect(),
            _ => Vec::new(),
        };
        let services = match self.kind {
            BinKind::Volume => Vec::new(),
            BinKind::Service => service.into_iter().collect(),
            _ => {
                let within = environments.iter().map(|row| &row.id);
                services::Entity::find()
                    .filter(services::Column::EnvironmentId.is_in(within))
                    .order_by_asc(services::Column::Id)
                    .all(&**tx)
                    .await?
            }
        };
        let volumes = match volume {
            Some(row) => vec![row],
            None => {
                let within = services.iter().map(|row| &row.id);
                volumes::Entity::find()
                    .filter(volumes::Column::ServiceId.is_in(within))
                    .order_by_asc(volumes::Column::Id)
                    .all(&**tx)
                    .await?
            }
        };
        Ok(Item { name, deleted_at, target, environments, services, volumes })
    }
}

impl Item {
    fn all_deleted_at(&self) -> impl Iterator<Item = Option<i64>> {
        std::iter::once(self.deleted_at)
            .chain(self.environments.iter().map(|row| row.deleted_at))
            .chain(self.services.iter().map(|row| row.deleted_at))
            .chain(self.volumes.iter().map(|row| row.deleted_at))
    }

    /// Its own ID and those of everything in it.
    fn ids(&self, own: &str) -> Vec<String> {
        let mut ids = vec![own.to_owned()];
        ids.extend(self.environments.iter().map(|row| row.id.clone()));
        ids.extend(self.services.iter().map(|row| row.id.clone()));
        ids.extend(self.volumes.iter().map(|row| row.id.clone()));
        ids
    }

    async fn removed(&self, tx: &WriteTx) -> Result<Removed> {
        let mut service_ids: Vec<_> = self.volumes.iter().map(|row| &row.service_id).collect();
        service_ids.extend(self.services.iter().map(|row| &row.id));
        let services = services::Entity::find()
            .filter(services::Column::Id.is_in(service_ids.iter().copied()))
            .all(&**tx)
            .await?;
        let more = service_servers::Entity::find()
            .filter(service_servers::Column::ServiceId.is_in(service_ids))
            .all(&**tx)
            .await?;
        let servers = |service_id: &str| {
            let first = services.iter().filter(|row| row.id == service_id).map(|r| &r.server_id);
            let more = more.iter().filter(|row| row.service_id == service_id).map(|r| &r.server_id);
            let mut ids: Vec<_> = first.chain(more).cloned().collect();
            ids.sort();
            ids.dedup();
            ids
        };
        Ok(Removed {
            services: self
                .services
                .iter()
                .map(|row| RemovedService {
                    id: row.id.clone(),
                    slug: row.slug.clone(),
                    server_ids: servers(&row.id),
                })
                .collect(),
            volumes: self
                .volumes
                .iter()
                .map(|row| RemovedVolume {
                    id: row.id.clone(),
                    service_id: row.service_id.clone(),
                    name: row.name.clone(),
                    kind: row.kind,
                    server_ids: servers(&row.service_id),
                })
                .collect(),
        })
    }
}

#[derive(Debug, Default)]
pub struct Emptied {
    pub removed: Vec<Removed>,
    /// The ID of what could not be removed, and why. It is tried again the next time.
    pub failed: Vec<(String, Error)>,
}

/// Removes everything that has been in the bin for 7 days.
pub async fn empty_bin(cx: &Cx) -> Result<Emptied> {
    let mut emptied = Emptied::default();
    // From the outside to the inside, so that what is in a project goes together with it.
    for kind in [BinKind::Project, BinKind::Environment, BinKind::Service, BinKind::Volume] {
        for (id, deleted_at) in due(cx, kind).await? {
            let purge = PurgeItem { kind, id: id.clone(), deleted_at };
            match run(cx, &Actor::system("bin"), purge).await {
                Ok(Outcome::Done { value, .. }) => emptied.removed.push(value),
                Ok(Outcome::Waiting { .. }) => {}
                Err(error) => emptied.failed.push((id, error)),
            }
        }
    }
    Ok(emptied)
}

/// ID and time of what is due. It may be restored before its turn, so [`PurgeItem`] looks again.
async fn due(cx: &Cx, kind: BinKind) -> Result<Vec<(String, i64)>> {
    let until = cx.clock.now_ms() - KEPT_MS;
    macro_rules! find {
        ($table:ident) => {
            $table::Entity::find()
                .select_only()
                .columns([$table::Column::Id, $table::Column::DeletedAt])
                .filter($table::Column::DeletedAt.lte(until))
                .order_by_asc($table::Column::Id)
                .into_tuple()
                .all(cx.db.read())
                .await?
        };
    }
    Ok(match kind {
        BinKind::Project => find!(projects),
        BinKind::Environment => find!(environments),
        BinKind::Service => find!(services),
        BinKind::Volume => find!(volumes),
    })
}
