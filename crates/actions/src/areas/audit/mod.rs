//! Removing things for good, 7 days after they went into the bin.
//!
//! Only [`empty_bin`] does this by itself. The rows go first, because from then on nobody can
//! restore them. In the same step every server gets a job with what may be left in its Docker
//! ([`Removed`]), because no row says so any more afterwards.

mod limit;

use std::collections::HashSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{
        audit_events, domains, env_vars, environments, limits, projects, servers, services,
        settings, undo_steps, volumes,
    },
    kinds::VolumeKind,
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        QueryTrait, sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use self::limit::{
    CHOICES, Keep, SetHistoryLimit, ShortenHistory, TIME_TO_UNDO_MS, delete_old, keep, keep_target,
    shorten,
};
use super::backups::service_removed;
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

/// What may be left in Docker, for the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    /// Only environments that are gone too.
    pub environments: Vec<String>,
    pub services: Vec<String>,
    /// Without folders of the server, because those belong to its owner and stay.
    /// The name of a volume in Docker is its ID.
    pub volumes: Vec<String>,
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
        let removed = item.removed();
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
        delete_settings(tx, &item, &ids).await?;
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

        service_removed(cx, tx, &removed.services).await?;
        // The database removes everything below it.
        match self.kind {
            BinKind::Project => projects::Entity::delete_by_id(&self.id).exec(&**tx).await?,
            BinKind::Environment => {
                environments::Entity::delete_by_id(&self.id).exec(&**tx).await?
            }
            BinKind::Service => services::Entity::delete_by_id(&self.id).exec(&**tx).await?,
            BinKind::Volume => volumes::Entity::delete_by_id(&self.id).exec(&**tx).await?,
        };
        clean_up_later(cx, tx, &removed).await?;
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

    fn removed(&self) -> Removed {
        let in_docker = self
            .volumes
            .iter()
            .filter(|row| matches!(row.kind, VolumeKind::Volume | VolumeKind::File));
        Removed {
            environments: self.environments.iter().map(|row| row.id.clone()).collect(),
            services: self.services.iter().map(|row| row.id.clone()).collect(),
            volumes: in_docker.map(|row| row.id.clone()).collect(),
        }
    }
}

/// The areas keep some settings of one thing under a name that ends in `:` and its ID, such as
/// `login_gate:svc_…`. The database does not know that they belong together.
async fn delete_settings(tx: &WriteTx, item: &Item, ids: &[String]) -> Result<()> {
    let services = item.services.iter().map(|row| &row.id);
    let domains = domains::Entity::find().filter(domains::Column::ServiceId.is_in(services));
    let domains = domains.all(&**tx).await?;
    let ids: HashSet<&str> =
        ids.iter().map(String::as_str).chain(domains.iter().map(|row| row.id.as_str())).collect();
    let keys: Vec<String> = settings::Entity::find()
        .select_only()
        .column(settings::Column::Key)
        .into_tuple()
        .all(&**tx)
        .await?;
    let gone =
        keys.into_iter().filter(|key| key.rsplit_once(':').is_some_and(|(_, id)| ids.contains(id)));
    settings::Entity::delete_many().filter(settings::Column::Key.is_in(gone)).exec(&**tx).await?;
    Ok(())
}

/// Saves a job for every server, because an app may have been on another one before.
async fn clean_up_later(cx: &Cx, tx: &WriteTx, removed: &Removed) -> Result<()> {
    if *removed == Removed::default() {
        return Ok(());
    }
    for server in servers::Entity::find().all(&**tx).await? {
        let job = NewJob {
            kind: JobKind::Purge,
            payload: json!({ "handler": PurgeItem::NAME, "removed": removed }),
            server_id: server.id,
            group_key: None,
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct Emptied {
    pub removed: Vec<Removed>,
    /// The ID of what could not be removed, and why. It is tried again the next time.
    pub failed: Vec<(String, Error)>,
}

/// The setting that says when the bin was looked at.
const LOOKED: &str = "bin";
/// It is looked at every hour. After a longer gap, the database may be an older copy.
const GAP_MS: i64 = 2 * 60 * 60 * 1000;
const WAIT_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Serialize, Deserialize)]
struct Looked {
    looked_at: i64,
    wait_until: i64,
    /// Never a gap since Podnest was installed.
    #[serde(default)]
    always: bool,
}

/// Whether the database can be trusted to be the newest one, by the same rule as for the bin. Ask
/// this before you remove data because the database says that it is not needed. An older copy does
/// not know what happened since.
pub async fn is_newest(cx: &Cx) -> Result<bool> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(LOOKED));
    let row = row.one(cx.db.read()).await?;
    let looked = row.and_then(|row| serde_json::from_value::<Looked>(row.value?.0).ok());
    let now = cx.clock.now_ms();
    Ok(looked.is_some_and(|looked| {
        (0..=GAP_MS).contains(&(now - looked.looked_at))
            && (looked.always || now >= looked.wait_until)
    }))
}

/// Whether what is in the bin can be trusted. In an older copy of the database, an app that was
/// restored since is still in the bin, and may be due. So after a gap, or if the clock went back,
/// a person has a day to see that and to restore it again.
///
/// A server that is off for hours each day never gets there, so its bin stays full.
async fn may_empty(cx: &Cx) -> Result<bool> {
    let now = cx.clock.now_ms();
    let tx = cx.db.begin_write().await?;
    let row = settings::Entity::find().filter(settings::Column::Key.eq(LOOKED)).one(&*tx).await?;
    let old = row.as_ref().and_then(|row| row.value.as_ref());
    let old = old.and_then(|value| serde_json::from_value::<Looked>(value.0.clone()).ok());
    let old = old.filter(|old| (0..=GAP_MS).contains(&(now - old.looked_at)));
    let always = old.as_ref().map_or(row.is_none(), |old| old.always);
    let wait_until = old.map_or(now + WAIT_MS, |old| old.wait_until);
    let new = settings::ActiveModel {
        id: Set(row.as_ref().map_or_else(|| new_id("set"), |row| row.id.clone())),
        key: Set(LOOKED.to_owned()),
        value: Set(Some(Json(json!(Looked { looked_at: now, wait_until, always })))),
        value_sealed: Set(None),
    };
    if row.is_some() {
        settings::Entity::update(new).exec(&*tx).await?;
    } else {
        settings::Entity::insert(new).exec_without_returning(&*tx).await?;
    }
    tx.commit().await?;
    Ok(now >= wait_until)
}

/// Removes everything that has been in the bin for 7 days. Call it every hour: after a longer gap
/// it waits a day before it removes anything.
pub async fn empty_bin(cx: &Cx) -> Result<Emptied> {
    if may_empty(cx).await? { empty_now(cx).await } else { Ok(Emptied::default()) }
}

/// The same without the wait. For tests.
#[doc(hidden)]
pub async fn empty_now(cx: &Cx) -> Result<Emptied> {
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
