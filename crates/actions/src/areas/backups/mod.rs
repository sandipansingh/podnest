//! Backups: the stores that keep them, the plans that make them, and restoring them.
//!
//! An action only saves what should happen, together with a job. `podnest_engine::backups` does the
//! work. Files are encrypted before they leave the server, so a store never sees the data.

mod calls;
mod check_store;
mod download;
mod import;
mod keep;
mod make;
mod plans;
mod recovery;
mod restore;
mod schedule;
mod stores;
#[cfg(test)]
mod tests;
mod verify;
mod with_deploy;

use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backup_stores, backups, jobs, services, volumes},
    kinds::{BackupReason, BackupState, JobState, ServiceKind, StoreKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        sea_query::Expr,
    },
};
use serde_json::{Value, json};

use crate::{
    Cx, LOCAL_SERVER, Target,
    areas::{compose, databases, environments::Place, volumes::server_folder_of},
    instance_team,
};

pub use calls::{call_url, parse as parse_call_url, plans_that_call};
pub use check_store::{CHECK_STORE, CheckStore, StoreChecked, check_soon, store_problems};
pub use download::{DownloadBackup, FILE_ENDING, file_name, with_ending};
pub use import::{
    BackupFromFile, FILES_GROUP, FROM_FILE, FROM_FILE_FOLDER, LARGEST_FILE, dump_file, dumps,
};
pub use keep::{ByTime, Kept};
pub use make::{CreateBackup, DeleteBackup, STOPPED, StopBackup, is_stopped};
pub use plans::{ChangePlan, CreatePlan, DeletePlan, PlanEdit, PutBackPlan, changed_at, expiry};
pub use recovery::{
    Held, Recovery, RecoveryFileMade, all_held_data, held_data, hold_data, recovery,
};
pub use restore::RestoreData;
pub use schedule::Schedule;
pub use stores::{
    ChangeStore, CreateStore, DeleteStore, Fields, PutBackStore, open, provider, settings,
};
pub use verify::{
    VERIFY, VerifyBackup, is_checked, is_tried, trial_of, verify_group, verify_later,
};
pub use with_deploy::{
    GO_BACK, GoBackWithDatabase, Mark, is_going_back, is_held_back, moment,
    refuse_while_going_back, save_before_deploy, warn_of_new_structure, ways_back,
};

/// The handlers of the jobs in `engine`. Each payload holds the `backup_id`.
pub const MAKE: &str = "backups.make";
pub const REMOVE: &str = "backups.remove";
/// Its payload also holds the `before_id`: the copy of the data from right before, which is made
/// first. It is empty if the person did not want one.
pub const RESTORE: &str = "backups.restore";

/// How long the backups of a plan stay after their service is gone, if the plan has no limit in days.
const KEEP_AFTER_SERVICE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long the copy from right before a restore is kept.
const KEEP_BEFORE_RESTORE_MS: i64 = 7 * DAY_MS;

/// In place of a service's ID: Podnest's own data, with everything that people set up. In the tables
/// this is an empty `service_id`.
pub const PODNEST: &str = "podnest";
/// Where files with Podnest's own data are in a store. An address cannot hold a dot, so no service
/// ever uses the same folder.
pub const OWN_FOLDER: &str = "podnest.install";

/// A service that has something to back up, and where it belongs.
#[derive(Clone, Debug)]
pub struct Subject {
    pub service: services::Model,
    /// Only this database inside a Compose project, by its name in the Compose file.
    pub part: Option<String>,
    pub place: Place,
}

impl Subject {
    /// Not in the bin.
    pub async fn find(db: &impl ConnectionTrait, service_id: &str) -> Result<Self> {
        let missing = || Error::not_found("service");
        let service = services::Entity::find_by_id(service_id).one(db).await?;
        let service = service.filter(|service| service.deleted_at.is_none()).ok_or_else(missing)?;
        let place = Place::find(db, &service.environment_id).await?;
        if !place.is_active() {
            return Err(missing());
        }
        Ok(Self { service, part: None, place })
    }

    /// Only one database inside a project. Whether it is there is asked by `check_part`.
    pub fn only(self, part: Option<String>) -> Result<Self> {
        if part.is_some() && !self.is_project() {
            return Err(Error::invalid("part", "Only a Compose project has databases inside."));
        }
        Ok(Self { part, ..self })
    }

    fn is_project(&self) -> bool {
        matches!(self.service.kind, ServiceKind::Compose | ServiceKind::Template)
    }

    /// Whether the live version of the project has this database.
    async fn check_part(&self, cx: &Cx, tx: &WriteTx) -> Result<()> {
        let Some(part) = &self.part else { return Ok(()) };
        let all = compose::databases_in(cx, &**tx, &self.service).await?;
        if all.iter().any(|(name, _)| name == part) {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "{} has no database named {part} that Podnest knows how to copy.",
            self.service.name
        )))
    }

    /// For people.
    pub fn name(&self) -> String {
        match &self.part {
            Some(part) => format!("{part} in {}", self.service.name),
            None => self.service.name.clone(),
        }
    }

    /// An app, a Compose project or a one-click service. Its backup holds all its volumes.
    pub fn has_files(&self) -> bool {
        self.service.kind != ServiceKind::Database && self.part.is_none()
    }

    /// The folders of the server that it uses. Only its volumes are copied.
    async fn server_folders(&self, db: &impl ConnectionTrait) -> Result<Vec<String>> {
        if !self.has_files() {
            return Ok(Vec::new());
        }
        let folders = if self.is_project() {
            let all = compose::StackSettings::read(&self.service.settings.0)?.server_folders;
            all.iter().filter_map(|text| compose::server_folder(text)).collect::<Vec<_>>()
        } else {
            let all = volumes::Entity::find()
                .filter(volumes::Column::ServiceId.eq(&self.service.id))
                .filter(volumes::Column::DeletedAt.is_null());
            all.all(db).await?.iter().filter_map(server_folder_of).collect()
        };
        let mut paths: Vec<_> = folders.into_iter().map(|(path, _)| path).collect();
        paths.sort_unstable();
        paths.dedup();
        Ok(paths)
    }

    pub fn target(&self, kind: &'static str, id: &str) -> Target {
        self.place.target(kind, id)
    }

    /// The container of a database must run to be copied or restored. Others must have volumes.
    pub async fn check_ready(&self, db: &impl ConnectionTrait) -> Result<()> {
        if self.has_files() {
            if volumes_of(db, &self.service.id).await?.is_empty() {
                return Err(Error::conflict(
                    "It has no volumes on the server, so there are no files to back up.",
                ));
            }
            return Ok(());
        }
        if self.part.is_some() {
            if self.service.live_deploy_id.is_none() {
                return Err(Error::conflict("This project does not run yet. Deploy it first."));
            }
            if compose::StackSettings::read(&self.service.settings.0)?.stopped {
                return Err(Error::conflict("This project is stopped. Start it first."));
            }
            return Ok(());
        }
        if databases::Settings::read(&self.service)?.stopped {
            return Err(Error::conflict("This database is stopped. Start it first."));
        }
        Ok(())
    }
}

/// What a backup is of.
#[derive(Clone, Debug)]
pub enum Thing {
    Service(Box<Subject>),
    Podnest { team_id: String },
}

impl Thing {
    /// `id` is that of a service, or `PODNEST`. `part` is one database inside a project.
    pub async fn find(db: &impl ConnectionTrait, id: &str, part: Option<&str>) -> Result<Self> {
        if id == PODNEST {
            if part.is_some() {
                return Err(Error::invalid("part", "Podnest has no databases inside."));
            }
            return Ok(Self::Podnest { team_id: instance_team(db).await? });
        }
        let subject = Subject::find(db, id).await?.only(part.map(str::to_owned))?;
        Ok(Self::Service(Box::new(subject)))
    }

    /// `id` is as it is saved, where Podnest itself is empty.
    pub async fn find_saved(
        db: &impl ConnectionTrait,
        id: Option<&str>,
        part: Option<&str>,
    ) -> Result<Self> {
        Self::find(db, id.unwrap_or(PODNEST), part).await
    }

    pub fn part(&self) -> Option<&str> {
        match self {
            Self::Service(subject) => subject.part.as_deref(),
            Self::Podnest { .. } => None,
        }
    }

    async fn check_part(&self, cx: &Cx, tx: &WriteTx) -> Result<()> {
        match self {
            Self::Service(subject) => subject.check_part(cx, tx).await,
            Self::Podnest { .. } => Ok(()),
        }
    }

    pub fn service_id(&self) -> Option<&str> {
        match self {
            Self::Service(subject) => Some(&subject.service.id),
            Self::Podnest { .. } => None,
        }
    }

    pub fn team_id(&self) -> &str {
        match self {
            Self::Service(subject) => &subject.place.project.team_id,
            Self::Podnest { team_id } => team_id,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Service(subject) => subject.name(),
            Self::Podnest { .. } => "Podnest".to_owned(),
        }
    }

    pub fn target(&self, kind: &'static str, id: &str) -> Target {
        match self {
            Self::Service(subject) => subject.target(kind, id),
            Self::Podnest { team_id } => team_target(team_id, kind, id),
        }
    }

    pub async fn check_ready(&self, db: &impl ConnectionTrait) -> Result<()> {
        match self {
            Self::Service(subject) => subject.check_ready(db).await,
            Self::Podnest { .. } => Ok(()),
        }
    }

    fn has_files(&self) -> bool {
        matches!(self, Self::Service(subject) if subject.has_files())
    }

    /// Copying files takes it offline, so that also needs the right to do this.
    fn needs_to_stop(&self) -> Vec<(String, Target)> {
        let target = self.target("service", self.service_id().unwrap_or_default());
        self.has_files().then(|| ("services.restart".to_owned(), target)).into_iter().collect()
    }

    /// `offline` is what the action was told, and decides about its risk.
    fn check_told(&self, offline: bool) -> Result<()> {
        if self.has_files() && !offline {
            return Err(Error::conflict(format!("{} is offline while it is copied.", self.name())));
        }
        Ok(())
    }

    /// What a person should know before it is saved in this place.
    async fn warnings(
        &self,
        db: &impl ConnectionTrait,
        store: &backup_stores::Model,
    ) -> Result<Vec<String>> {
        let own = matches!(self, Self::Podnest { .. });
        let mut warnings = warnings_of(store, own, self.has_files());
        let Self::Service(subject) = self else { return Ok(warnings) };
        let left_out = subject.server_folders(db).await?;
        if !left_out.is_empty() {
            warnings.push(format!("{NOT_COPIED} {}", left_out.join(", ")));
        }
        Ok(warnings)
    }
}

fn warnings_of(store: &backup_stores::Model, own: bool, has_files: bool) -> Vec<String> {
    let local = store.kind == StoreKind::Local;
    [(local, ON_THIS_SERVER), (own, NEEDS_RECOVERY_FILE), (has_files, STOPS)]
        .into_iter()
        .filter(|(applies, _)| *applies)
        .map(|(_, text)| text.to_owned())
        .collect()
}

const ON_THIS_SERVER: &str = "This place is on the server itself. If the server is lost, the backups \
                              are lost with it.";
const NOT_COPIED: &str =
    "These folders of the server are not in the backup, so copy them yourself:";
const STOPS: &str = "It is offline while its volumes are copied, so that no file changes halfway. It \
                     starts again by itself. With many files this can take minutes, so choose an hour \
                     with few visitors.";
const NEEDS_RECOVERY_FILE: &str = "To restore Podnest on a new server you need its recovery file. Run \
                                   podnest-admin recovery-file on this server, and keep what it \
                                   prints somewhere else. Without it nobody can open the backups.";

/// Whether something is offline while it is copied. `id` is that of a service, or `PODNEST`. One that
/// is not there is refused later. A single database inside a project stays in use.
pub async fn goes_offline(db: &impl ConnectionTrait, id: &str, part: Option<&str>) -> Result<bool> {
    match Thing::find(db, id, part).await {
        Err(Error::NotFound { .. } | Error::Invalid { .. }) => Ok(false),
        thing => Ok(thing?.has_files()),
    }
}

/// Whether a backup holds Podnest's own data. Its `service_id` is also empty if the service was
/// removed for good, even before the backup began, so only the folder tells.
pub fn is_own(backup: &backups::Model) -> bool {
    let in_folder = |name: &String| name.split('/').next() == Some(OWN_FOLDER);
    backup.service_id.is_none() && backup.location.as_ref().is_some_and(in_folder)
}

/// The volumes of a service, by name. Each has the name of its row's ID in Docker.
pub async fn volumes_of(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Vec<volumes::Model>> {
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::Name);
    Ok(rows.all(db).await?)
}

/// What to back up, and why.
#[derive(Clone, Debug)]
pub struct NewBackup {
    /// Or `PODNEST`.
    pub service_id: String,
    /// Only this database inside a project.
    pub part: Option<String>,
    pub store_id: String,
    pub plan_id: Option<String>,
    pub reason: BackupReason,
    /// Empty keeps it until somebody deletes it, or its plan has enough newer ones.
    pub expires_at: Option<i64>,
}

/// Saves a new backup together with the job that makes it, and returns its ID. The caller has
/// checked the permission, or is Podnest itself.
pub async fn enqueue(cx: &Cx, tx: &WriteTx, new: NewBackup) -> Result<String> {
    let id = new_id("bak");
    enqueue_as(cx, tx, &id, new).await?;
    Ok(id)
}

/// Like `enqueue`, but the backup starts only after some time.
pub async fn enqueue_later(cx: &Cx, tx: &WriteTx, new: NewBackup, wait_ms: i64) -> Result<String> {
    let id = new_id("bak");
    enqueue_at(tx, &id, new, cx.clock.now_ms() + wait_ms).await?;
    Ok(id)
}

async fn enqueue_as(cx: &Cx, tx: &WriteTx, id: &str, new: NewBackup) -> Result<()> {
    enqueue_at(tx, id, new, cx.clock.now_ms()).await
}

async fn enqueue_at(tx: &WriteTx, id: &str, new: NewBackup, run_at_ms: i64) -> Result<()> {
    let thing = Thing::find(&**tx, &new.service_id, new.part.as_deref()).await?;
    insert(tx, id, new, &thing).await?;
    let (server_id, group_key) = match thing {
        Thing::Service(subject) => (subject.service.server_id, subject.service.id),
        Thing::Podnest { .. } => (LOCAL_SERVER.to_owned(), PODNEST.to_owned()),
    };
    let job = NewJob {
        kind: JobKind::Backup,
        payload: json!({ "handler": MAKE, "backup_id": id }),
        server_id,
        // The same as for every other change of this service, so that they never overlap.
        group_key: Some(group_key),
        run_at_ms,
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// For a job that makes the backup itself, before it changes the service.
pub(in crate::areas) async fn insert_only(tx: &WriteTx, id: &str, new: NewBackup) -> Result<()> {
    let thing = Thing::find(&**tx, &new.service_id, new.part.as_deref()).await?;
    insert(tx, id, new, &thing).await
}

/// Saves only the row. Something else must make the backup.
async fn insert(tx: &WriteTx, id: &str, new: NewBackup, thing: &Thing) -> Result<()> {
    store_of_team(&**tx, &new.store_id, thing.team_id()).await?;
    let row = backups::ActiveModel {
        id: Set(id.to_owned()),
        plan_id: Set(new.plan_id),
        service_id: Set(thing.service_id().map(str::to_owned)),
        part: Set(new.part),
        // `is_own` asks for it before the backup begins. Then it gets the real name.
        location: Set(thing.service_id().is_none().then(|| format!("{OWN_FOLDER}/{id}.backup"))),
        store_id: Set(new.store_id),
        state: Set(BackupState::Queued),
        reason: Set(new.reason),
        expires_at: Set(new.expires_at),
        ..Default::default()
    };
    backups::Entity::insert(row).exec_without_returning(&**tx).await?;
    Ok(())
}

/// The folder of a service in a store. A single database inside a project has its own. An address
/// cannot hold a dot, so no other service has it.
pub fn folder(slug: &str, part: Option<&str>) -> String {
    match part {
        Some(part) => format!("{slug}{PART}{part}"),
        None => slug.to_owned(),
    }
}

/// The address and the database in the name of such a folder.
pub fn from_folder(folder: &str) -> (&str, Option<&str>) {
    folder.split_once(PART).map_or((folder, None), |(slug, part)| (slug, Some(part)))
}

const PART: &str = ".db.";

/// A store of this team. One of another team counts as missing.
pub async fn store_of_team(
    db: &impl ConnectionTrait,
    id: &str,
    team_id: &str,
) -> Result<backup_stores::Model> {
    let store = backup_stores::Entity::find_by_id(id)
        .filter(backup_stores::Column::TeamId.eq(team_id))
        .one(db)
        .await?;
    store.ok_or_else(|| Error::invalid("store_id", "This place for backups was not found."))
}

/// Where a backup belongs. After its service was removed for good, only the team is left.
pub async fn target_of(db: &impl ConnectionTrait, backup: &backups::Model) -> Result<Target> {
    if let Some(id) = &backup.service_id
        && let Some(service) = services::Entity::find_by_id(id).one(db).await?
    {
        return Ok(Place::find(db, &service.environment_id).await?.target("backup", &backup.id));
    }
    let store = backup_stores::Entity::find_by_id(&backup.store_id).one(db).await?;
    let store = store.ok_or_else(|| Error::not_found("backup"))?;
    Ok(team_target(&store.team_id, "backup", &backup.id))
}

pub fn team_target(team_id: &str, kind: &'static str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind,
        id: Some(id.to_owned()),
    }
}

/// The payloads of all jobs that wait or run, of any kind. A backup that one of them names must
/// stay.
pub async fn open_jobs(db: &impl ConnectionTrait) -> Result<Vec<Value>> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    Ok(jobs.into_iter().map(|job| job.payload.0).collect())
}

/// Whether one of these jobs needs the backup.
pub fn is_named(jobs: &[Value], backup_id: &str) -> bool {
    jobs.iter().any(|job| job["backup_id"] == *backup_id || job["before_id"] == *backup_id)
}

async fn find_backup(tx: &WriteTx, id: &str) -> Result<backups::Model> {
    let row = backups::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("backup"))
}

/// The job that takes a file out of its store, and then forgets the backup.
pub async fn remove_later(cx: &Cx, tx: &WriteTx, backup_id: &str) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Backup,
        payload: json!({ "handler": REMOVE, "backup_id": backup_id }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Call this right before services are removed for good. Their plans go with them, so nothing counts
/// how many of their backups to keep any more: those get an end now. What a person made stays.
pub async fn service_removed(cx: &Cx, tx: &WriteTx, service_ids: &[String]) -> Result<()> {
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.is_in(service_ids))
        .all(&**tx)
        .await?;
    plans::forget(tx, plans.iter().map(|plan| &*plan.id)).await?;
    for plan in plans {
        let made_now = expiry(&plan, cx.clock.now_ms());
        let end = made_now.unwrap_or(cx.clock.now_ms() + KEEP_AFTER_SERVICE_MS);
        backups::Entity::update_many()
            .col_expr(backups::Column::ExpiresAt, Expr::value(end))
            .filter(backups::Column::PlanId.eq(&plan.id))
            .filter(backups::Column::ExpiresAt.is_null())
            .exec(&**tx)
            .await?;
    }
    recovery::forget_data(tx, service_ids).await
}
