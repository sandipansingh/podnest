//! Going back to an earlier version of an app together with its database.
//!
//! `engine` notes with every deploy which database the app uses and what its structure was, before
//! and after. That tells here which versions the data of now may not fit, and which copy of the
//! database belongs to an earlier version.

use async_trait::async_trait;
use podnest_core::{Error, Result, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backups, deploys, jobs, services},
    kinds::{BackupReason, BackupState, DeployState, JobState},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    DAY_MS, KEEP_BEFORE_RESTORE_MS, NewBackup, REMOVE, Subject, Thing, enqueue, find_backup,
    insert, open_jobs,
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        copies::MOVED,
        databases::{self, folders},
        deploys::{RUNNING, switch_group},
        moves::{is_moving, left},
        services::Found,
        spread::{copies_of, is_leaving},
        teams::limits,
        volumes::needs_for_version,
    },
    register_action,
};

/// The handler of the job in `engine`. Its payload holds the `service_id` of the app, the
/// `deploy_id`, the `backup_id` and the `before_id`.
pub const GO_BACK: &str = "backups.go_back";

const KEEP_BEFORE_DEPLOY_MS: i64 = 30 * DAY_MS;

/// The database an app used at some moment, as it is saved with a deploy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// The ID of its service.
    pub database: String,
    /// A fingerprint of its structure. Empty if it could not be read, or if this kind of database
    /// has none.
    pub structure: Option<String>,
}

impl Mark {
    pub fn read(text: &str) -> Option<Self> {
        let (database, structure) = text.split_once(':')?;
        let structure = (!structure.is_empty()).then(|| structure.to_owned());
        Some(Self { database: database.to_owned(), structure })
    }

    pub fn write(&self) -> String {
        format!("{}:{}", self.database, self.structure.as_deref().unwrap_or_default())
    }

    fn before(deploy: &deploys::Model) -> Option<Self> {
        deploy.schema_before.as_deref().and_then(Self::read)
    }

    /// How a deploy left the database.
    fn after(deploy: &deploys::Model) -> Option<Self> {
        deploy.schema_after.as_deref().and_then(Self::read)
    }

    /// Only if both are known and about the same database.
    fn differs(&self, other: &Self) -> bool {
        self.database == other.database
            && self.structure.is_some()
            && other.structure.is_some()
            && self.structure != other.structure
    }
}

/// Has the database saved before a new version starts, in the place where its backups go. `None`
/// if there is no such place yet.
pub async fn save_before_deploy(
    cx: &Cx,
    tx: &WriteTx,
    database_id: &str,
) -> Result<Option<String>> {
    let plan = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.eq(database_id))
        .order_by_desc(backup_plans::Column::Enabled)
        .order_by_desc(backup_plans::Column::Id)
        .one(&**tx)
        .await?;
    let store_id = match plan {
        Some(plan) => Some(plan.store_id),
        None => good_copies(database_id).one(&**tx).await?.map(|backup| backup.store_id),
    };
    let Some(store_id) = store_id else { return Ok(None) };
    let new = NewBackup {
        service_id: database_id.to_owned(),
        part: None,
        store_id,
        plan_id: None,
        reason: BackupReason::BeforeDeploy,
        expires_at: Some(cx.clock.now_ms() + KEEP_BEFORE_DEPLOY_MS),
    };
    enqueue(cx, tx, new).await.map(Some)
}

/// The jobs that take an app back and are not over. A failed one is over when `engine` has decided
/// what happens to the app, told the team, and written `ended` into its payload.
pub async fn ways_back(db: &impl ConnectionTrait) -> Result<Vec<jobs::Model>> {
    let mut jobs = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Restore))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running, JobState::Failed]))
        .all(db)
        .await?;
    jobs.retain(|job| {
        let payload = &job.payload.0;
        payload["handler"] == GO_BACK && (job.state != JobState::Failed || payload["ended"] != true)
    });
    Ok(jobs)
}

/// Whether an app is being taken back together with its database. Its container must not be started
/// by anyone else meanwhile.
pub async fn is_going_back(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let jobs = ways_back(db).await?;
    Ok(jobs.iter().any(|job| job.payload.0["service_id"] == *service_id))
}

/// For everything that would start a version of the app, or change which one is live.
pub async fn refuse_while_going_back(db: &impl ConnectionTrait, service_id: &str) -> Result<()> {
    if is_going_back(db, service_id).await? {
        return Err(Error::conflict(
            "This app is being taken back together with its database. Wait until that is done.",
        ));
    }
    Ok(())
}

/// Whether automatic deploys are paused because the app went back with its database. A new version
/// would not go live, but could change the structure of the database again when it starts.
pub async fn is_held_back(db: &impl ConnectionTrait, service: &services::Model) -> Result<bool> {
    let Some(paused) = service.auto_deploy_paused_at else { return Ok(false) };
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Restore))
        .filter(jobs::Column::State.eq(JobState::Done))
        .all(db)
        .await?;
    Ok(jobs.iter().map(|job| &job.payload.0).any(|job| {
        job["handler"] == GO_BACK && job["service_id"] == *service.id && job["paused_at"] == paused
    }))
}

/// The names of the other apps whose live version uses this database. Apps have a database that is a
/// file as a folder, which they can also get without a new deploy.
async fn others_with(tx: &WriteTx, database: &Subject, app_id: &str) -> Result<Vec<String>> {
    let apps = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&database.service.environment_id))
        .filter(services::Column::Id.ne(app_id))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null())
        .order_by_asc(services::Column::Id)
        .all(&**tx)
        .await?;
    let live = apps.iter().filter_map(|app| app.live_deploy_id.as_deref());
    let live = deploys::Entity::find().filter(deploys::Column::Id.is_in(live)).all(&**tx).await?;
    let folders = folders(&**tx, &database.service.id, "").await?;
    let uses = |app: &services::Model| {
        folders.iter().any(|folder| folder.service_id == app.id)
            || live.iter().any(|deploy| {
                let mark = Mark::after(deploy).or_else(|| Mark::before(deploy));
                deploy.service_id == app.id
                    && mark.is_some_and(|m| m.database == database.service.id)
            })
    };
    Ok(apps.iter().filter(|app| uses(app)).map(|app| app.name.clone()).collect())
}

/// Finished ones that did not fail their check, the newest first. A file from elsewhere is not one of
/// them: its data may never have been in this database.
fn good_copies(database_id: &str) -> podnest_db::sea_orm::Select<backups::Entity> {
    backups::Entity::find()
        .filter(backups::Column::ServiceId.eq(database_id))
        .filter(backups::Column::State.eq(BackupState::Done))
        .filter(backups::Column::VerifyResult.is_null())
        .filter(backups::Column::Reason.ne(BackupReason::Upload))
        .order_by_desc(backups::Column::Id)
}

/// What to say before going back to a version with the code only. Empty if the database still has
/// the structure that this version left.
pub async fn warn_of_new_structure(
    tx: &WriteTx,
    live_id: Option<&str>,
    deploy: &deploys::Model,
) -> Result<Option<String>> {
    let Some(live_id) = live_id else { return Ok(None) };
    let live = deploys::Entity::find_by_id(live_id).one(&**tx).await?;
    let marks = (live.as_ref().and_then(Mark::after), Mark::after(deploy));
    let (Some(now), Some(then)) = marks else { return Ok(None) };
    if !now.differs(&then) {
        return Ok(None);
    }
    let name = match Subject::find(&**tx, &now.database).await {
        Ok(subject) => subject.service.name,
        Err(_) => "The database".to_owned(),
    };
    Ok(Some(format!(
        "{name} has another structure than when this version was live, so this version may not work \
         with it. You can also go back with the database."
    )))
}

/// Makes an earlier deploy live again, and gives its database the data from that time.
#[derive(Serialize, Deserialize)]
pub struct GoBackWithDatabase {
    pub deploy_id: String,
    /// Which copy to use. Empty means the one that fits the deploy.
    backup_id: Option<String>,
    before_id: String,
}

/// Everything that belongs to one way back.
struct Way {
    deploy: deploys::Model,
    app: Found,
    database: Subject,
    copy: backups::Model,
}

impl GoBackWithDatabase {
    pub fn new(deploy_id: impl Into<String>) -> Self {
        Self::with_copy(deploy_id, None)
    }

    fn with_copy(deploy_id: impl Into<String>, backup_id: Option<String>) -> Self {
        Self { deploy_id: deploy_id.into(), backup_id, before_id: new_id("bak") }
    }

    async fn app(&self, tx: &WriteTx) -> Result<(deploys::Model, Found)> {
        let missing = || Error::not_found("deploy");
        let deploy = deploys::Entity::find_by_id(&self.deploy_id).one(&**tx).await?;
        let deploy = deploy.ok_or_else(missing)?;
        let app = Found::find_active(&**tx, &deploy.service_id).await.map_err(|_| missing())?;
        Ok((deploy, app))
    }

    /// One that runs starts a version at the same time. One that waits is canceled, but a move to
    /// another environment must not be lost.
    async fn check_switches(&self, tx: &WriteTx, app: &Found) -> Result<()> {
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(switch_group(&app.service.id)))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .all(&**tx)
            .await?;
        if jobs
            .iter()
            .any(|job| job.state == JobState::Running || job.payload.0["handler"] == MOVED)
        {
            return Err(Error::conflict(
                "Another version of this app is starting or stopping. Try again in a moment.",
            ));
        }
        Ok(())
    }

    async fn find(&self, tx: &WriteTx) -> Result<Way> {
        let (deploy, app) = self.app(tx).await?;
        let mark = Mark::after(&deploy).or_else(|| Mark::before(&deploy)).ok_or_else(|| {
            Error::conflict(
                "Podnest does not know which database this version used. Go back with the code \
                 only, or restore a backup of the database yourself.",
            )
        })?;
        let database = Subject::find(&**tx, &mark.database).await.map_err(|_| {
            Error::conflict("The database that this version used is no longer there.")
        })?;
        // It only follows the app inside its own environment.
        if database.service.environment_id != app.service.environment_id {
            return Err(Error::conflict("The database of this version is in another environment."));
        }
        // The version would start without the file, while the others with the folder lose their data.
        if databases::is_file(&**tx, &database.service.id).await?
            && !folders(&**tx, &database.service.id, "")
                .await?
                .iter()
                .any(|folder| folder.service_id == app.service.id)
        {
            return Err(Error::conflict(format!(
                "This app no longer has the folder of {}. Give it back first, or go back with the \
                 code only.",
                database.service.name
            )));
        }
        let copy = match &self.backup_id {
            Some(id) => find_backup(tx, id).await.ok().filter(|copy| {
                copy.state == BackupState::Done
                    && copy.service_id.as_ref() == Some(&database.service.id)
            }),
            None => copy_for(tx, &deploy, &mark).await?,
        };
        let copy = copy.ok_or_else(|| {
            Error::conflict(format!(
                "There is no copy of {} from the time of this version. Go back with the code only, \
                 or restore another backup yourself.",
                database.service.name
            ))
        })?;
        Ok(Way { deploy, app, database, copy })
    }
}

/// Something after a version was last live that may have changed the database.
struct Later {
    at_ms: i64,
    /// The version that started then.
    deploy: deploys::Model,
    /// The copy that was made right before.
    copy: Option<String>,
}

/// What happened since `from`, the oldest first: new deploys, and versions that went live again.
async fn later(tx: &WriteTx, deploy: &deploys::Model, from: i64) -> Result<Vec<Later>> {
    let others = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&deploy.service_id))
        .filter(deploys::Column::Id.ne(&deploy.id))
        .order_by_asc(deploys::Column::Number)
        .all(&**tx)
        .await?;
    let find = |id: &str| others.iter().find(|other| other.id == id).cloned();
    let mut all = Vec::new();
    for other in &others {
        if let Some(at_ms) = other.started_at {
            let copy = other.database_backup_id.clone();
            all.push(Later { at_ms, deploy: other.clone(), copy });
        }
        // Its last time only. The jobs below know the times before that.
        if let Some(at_ms) = other.live_at {
            all.push(Later { at_ms, deploy: other.clone(), copy: None });
        }
    }
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::Kind.is_in([JobKind::Switch, JobKind::Restore]))
        .filter(jobs::Column::State.ne(JobState::Canceled))
        .all(&**tx)
        .await?;
    for job in jobs {
        let payload = &job.payload.0;
        let with_database = payload["handler"] == GO_BACK;
        // Then the database got its data back.
        if with_database && job.state == JobState::Failed {
            continue;
        }
        if !with_database && payload["handler"] != "rollback" && payload["handler"] != "switch" {
            continue;
        }
        let Some(deploy) = payload["deploy_id"].as_str().and_then(find) else { continue };
        let Some(at_ms) = created_at_ms(&job.id) else { continue };
        let copy = payload["before_id"].as_str().map(str::to_owned);
        all.push(Later { at_ms, deploy, copy });
    }
    // Two can have the same time, and then the number tells which one came first.
    all.retain(|later| (later.at_ms, later.deploy.number) > (from, deploy.number));
    // At the same moment, the one with a copy counts.
    all.sort_by_key(|later| (later.at_ms, later.copy.is_none()));
    Ok(all)
}

/// The copy that a version should get: the last one from before another version changed the
/// structure of the database, counted from when this one was last live. If none did, the last one
/// from before the next version.
async fn copy_for(
    tx: &WriteTx,
    deploy: &deploys::Model,
    mark: &Mark,
) -> Result<Option<backups::Model>> {
    // Without it, no data was ever made with this version.
    let Some(from) = deploy.live_at else { return Ok(None) };
    let later = later(tx, deploy, from).await?;
    let changes = |one: &&Later| {
        let marks = [Mark::before(&one.deploy), Mark::after(&one.deploy)];
        marks.into_iter().flatten().any(|other| other.differs(mark))
    };
    // One that never went live only counts if it changed something: most of them failed to build.
    let was_live = |one: &&Later| one.deploy.live_at.is_some();
    let next = later.iter().find(changes).or_else(|| later.iter().find(was_live));

    let own = next.filter(|next| {
        // If the structure was already another one, something else changed it before this copy. The
        // copy from before going back has the structure of this version, which was live.
        let started = next.deploy.database_backup_id == next.copy;
        !started
            || Mark::before(&next.deploy)
                .is_some_and(|before| before.database == mark.database && !before.differs(mark))
    });
    if let Some(id) = own.and_then(|next| next.copy.as_ref()) {
        let copy =
            good_copies(&mark.database).filter(backups::Column::Id.eq(id)).one(&**tx).await?;
        if copy.is_some() {
            return Ok(copy);
        }
    }
    let until = next.map_or(i64::MAX, |next| next.at_ms);
    let copies = good_copies(&mark.database).all(&**tx).await?;
    Ok(copies
        .into_iter()
        .find(|copy| created_at_ms(&copy.id).is_some_and(|made| made >= from && made <= until)))
}

/// For people, such as `2027-01-04 09:30 UTC`.
pub fn moment(at_ms: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

register_action!(GoBackWithDatabase);

#[async_trait]
impl Action for GoBackWithDatabase {
    const NAME: &'static str = "deploys.rollback_with_database";
    const PERMISSION: &'static str = "deploys.rollback";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (deploy, app) = self.app(tx).await?;
        Ok(app.place.target("deploy", deploy.id))
    }

    /// Whoever may go back may not always replace data.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (deploy, app) = self.app(tx).await?;
        let mut needs = needs_for_version(tx, &app.service.id, &deploy.id).await?;
        needs.push(("backups.restore".to_owned(), self.target(tx).await?));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (deploy, app) = self.app(tx).await?;
        if deploy.state != DeployState::Ready {
            return Err(Error::conflict("Only a deploy that was ready can go live again."));
        }
        if app.service.live_deploy_id.as_deref() == Some(&*deploy.id) {
            return Err(Error::conflict(
                "This deploy is already live. To change only the data, restore a backup.",
            ));
        }
        if deploy.image.is_none() {
            return Err(Error::conflict(
                "This version is not on the server any more. Please deploy it again.",
            ));
        }
        let Way { app, database, copy, .. } = self.find(tx).await?;
        database.check_ready(&**tx).await?;
        // A new version that starts meanwhile could change the restored database again.
        let running = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&app.service.id))
            .filter(deploys::Column::State.is_in(RUNNING))
            .one(&**tx)
            .await?;
        if running.is_some() {
            return Err(Error::conflict(
                "A deploy of this app is running. Wait for it, or stop it.",
            ));
        }
        refuse_while_going_back(&**tx, &app.service.id).await?;
        // Its version there would go on writing to the database, and only one server is stopped.
        if is_moving(&**tx, &app.service.id).await?
            || left(&**tx, &app.service.id).await?.iter().any(|left| !left.data)
        {
            return Err(Error::conflict(
                "This app is moving to another server, or still runs on the one it left. Wait until \
                 it runs on one server only.",
            ));
        }
        // Each copy would go on writing to the database too.
        if !copies_of(&**tx, &app.service.id).await?.is_empty()
            || is_leaving(&**tx, &app.service.id).await?
        {
            return Err(Error::conflict(
                "This app runs on several servers, or still leaves some of them. Take it back to \
                 one server first, and wait until it has left the others.",
            ));
        }
        self.check_switches(tx, &app).await?;
        let jobs = open_jobs(&**tx).await?;
        if jobs.iter().any(|job| job["handler"] == REMOVE && job["backup_id"] == *copy.id) {
            return Err(Error::conflict("The copy of the database is being deleted."));
        }

        let name = &database.service.name;
        let from = created_at_ms(&copy.id).unwrap_or_default();
        let mut warnings = vec![
            format!(
                "Everything that was saved in {name} after {} is taken out, by any app that uses \
                 it.",
                moment(from)
            ),
            "A fresh copy of the data that is there now is made first and kept for 7 days, so this \
             can be undone."
                .to_owned(),
            "The app is offline until the data is back.".to_owned(),
            "New versions do not start until you resume automatic deploys.".to_owned(),
        ];
        let others = others_with(tx, &database, &app.service.id).await?;
        if !others.is_empty() {
            warnings.push(format!(
                "{name} is also used by {}, which is not stopped. What is saved there until this is \
                 done can be lost for good: stop it first.",
                others.join(", ")
            ));
        }
        if let Some(problem) = &copy.verify_result {
            warnings.push(format!("This backup failed its last check: {problem}"));
        }
        Ok(Change {
            before: json!({ "live_deploy_id": app.service.live_deploy_id, "database": name }),
            after: json!({
                "live_deploy_id": deploy.id,
                "number": deploy.number,
                "database": name,
                "backup_id": copy.id,
                "data_from": from,
                "size_bytes": copy.size_bytes,
            }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let Way { deploy, app, database, copy } = self.find(tx).await?;
        limits::hold_version(tx, &app.service, &deploy).await?;
        let now = cx.clock.now_ms();
        let new = NewBackup {
            service_id: database.service.id.clone(),
            part: None,
            store_id: copy.store_id,
            plan_id: None,
            reason: BackupReason::BeforeRestore,
            expires_at: Some(now + KEEP_BEFORE_RESTORE_MS),
        };
        insert(tx, &self.before_id, new, &Thing::Service(Box::new(database.clone()))).await?;
        queue::cancel_waiting(tx, &switch_group(&app.service.id)).await?;
        let job = NewJob {
            kind: JobKind::Restore,
            payload: json!({
                "handler": GO_BACK,
                "service_id": app.service.id,
                "deploy_id": deploy.id,
                "backup_id": copy.id,
                "before_id": self.before_id,
                "paused_at": now,
            }),
            server_id: database.service.server_id.clone(),
            // The same as for every other change of this database.
            group_key: Some(database.service.id.clone()),
            run_at_ms: now,
        };
        queue::enqueue(tx, job).await?;

        let live = app.service.live_deploy_id.clone();
        let mut service = app.service.into_active_model();
        service.auto_deploy_paused_at = Set(Some(now));
        service.update(&**tx).await?;
        let undo = match live {
            Some(live) => Undo::Run {
                action: Self::NAME,
                args: json!(Self::with_copy(live, Some(self.before_id.clone()))),
                expects: json!({
                    "live_deploy_id": deploy.id,
                    "database": database.service.name,
                }),
            },
            None => Undo::Impossible { reason: "No other version was live before.".to_owned() },
        };
        Ok((Ref { id: deploy.id }, undo))
    }
}
