//! The server is lost for good: everything comes back on a new one.
//!
//! It needs two things from outside the lost server: a backup of Podnest itself, and the recovery
//! file, which holds the key of the old install and the login for the place of that backup.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use podnest_actions::{
    Actor, Cx, LOCAL_SERVER, Outcome,
    areas::{
        backups::{self as area, OWN_FOLDER, RESTORE, RecoveryFileMade},
        compose::StackSettings,
        databases,
        deploys::{CreateDeploy, RUNNING, Rollback},
    },
    instance_team, run,
};
use podnest_core::{Config, Error, OrInternal, Result, Secret, SecretBox, created_at_ms};
use podnest_db::{
    Db, WriteTx,
    entities::{
        backup_plans, backup_stores, backups, deploys, environments, jobs, projects, services,
        volumes,
    },
    kinds::{
        BackupReason, BackupState, DeployState, JobKind, JobState, ServiceKind, StoreKind,
        VolumeKind,
    },
    queue::{self, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter, QueryOrder, Statement, sea_query::Expr,
    },
};
use podnest_integrations::{backup_stores::BackupStore, open_with};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;

use super::{
    Backups, own,
    project::{has_files, is_project, set_stopped},
    seal,
};

/// In the payload of a restore: the server is new, so the database does not exist yet.
pub const AFTER_LOSS: &str = "after_loss";
/// Next to it: the project ran, so it starts once its files are back.
pub const RUNS: &str = "runs";
pub const DEPLOY_AGAIN: &str = "backups.deploy_again";
const AGAIN_MS: i64 = 5_000;
const OPEN: [BackupState; 2] = [BackupState::Queued, BackupState::Running];

/// What the recovery file holds, below its explanation.
#[derive(Serialize, Deserialize)]
struct Recovery {
    podnest_recovery: u32,
    key: String,
    place: StoreKind,
    settings: BTreeMap<String, String>,
}

impl Recovery {
    fn read(text: &str) -> Result<Self> {
        let wrong = || Error::invalid("recovery file", "This is not a complete recovery file.");
        let start = text.find('{').ok_or_else(wrong)?;
        // Without the cause, which could hold a piece of the file.
        let read: Self = serde_json::from_str(&text[start..]).map_err(|_| wrong())?;
        if read.podnest_recovery != 1 {
            return Err(Error::invalid(
                "recovery file",
                "This recovery file was made by a newer version of Podnest. Update Podnest first.",
            ));
        }
        Ok(read)
    }

    fn store(&self) -> Result<Box<dyn BackupStore>> {
        let settings =
            self.settings.iter().map(|(name, value)| (name.clone(), Secret::from(&**value)));
        // Whoever holds this file and works on the server is its owner.
        open_with(area::provider(self.place)?.id, settings.collect(), true)
    }
}

/// The text that the owner keeps away from the server. It opens everything, so it is only for
/// somebody who is signed in to the server itself.
pub async fn recovery_file(config: &Config, cx: &Cx) -> Result<String> {
    let db = cx.db.read();
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.is_null())
        .filter(backup_plans::Column::Enabled.eq(true));
    let stores: Vec<_> = plans.all(db).await?.into_iter().map(|plan| plan.store_id).collect();
    let place = backup_stores::Entity::find()
        .filter(backup_stores::Column::Id.is_in(stores))
        .filter(backup_stores::Column::Kind.ne(StoreKind::Local))
        .order_by_asc(backup_stores::Column::Id)
        .one(db)
        .await?;
    let place = place.ok_or_else(|| {
        Error::conflict(
            "Podnest does not save its own data outside this server yet, so a recovery file would \
             not help if the server is lost. First add a place for backups that is not on this \
             server, and a backup plan for Podnest itself.",
        )
    })?;
    let settings = area::settings(&cx.secrets, &place)?;
    let recovery = Recovery {
        podnest_recovery: 1,
        key: fs::read_to_string(config.key_file())?.trim().to_owned(),
        place: place.kind,
        settings: settings.iter().map(|(k, v)| (k.clone(), v.expose().to_owned())).collect(),
    };
    let made = run(cx, &Actor::system("terminal"), RecoveryFileMade::of(&place)).await?;
    if let Outcome::Waiting { .. } = made {
        return Err(Error::conflict("This waits for approval."));
    }
    let of = config.dashboard_domain.as_deref().unwrap_or("this server");
    let day = OffsetDateTime::from_unix_timestamp(cx.clock.now_ms() / 1000).internal()?.date();
    Ok(format!(
        "# Podnest recovery file of {of}, made on {day}.
#
# KEEP IT SECRET, AND NOT ON THE SERVER. Whoever has it can open every backup and every password
# that is saved in Podnest. Without it, nobody can open the backups if the server is lost.
#
# If the server is lost: install Podnest on a new one, copy this file there, and run
#     podnest-admin restore-server <this file>
#
# Make a new one when the place \"{}\" for backups changes.
{}
",
        place.name.replace(['\n', '\r'], " "),
        serde_json::to_string_pretty(&recovery).internal()?
    ))
}

/// Brings Podnest's own data back on a new server, from the newest backup that is intact. `web` and
/// `engine` must be stopped. When `engine` starts again, it restores the databases and deploys the
/// apps. Returns what the person should know.
///
/// Nothing is changed before the backup was opened and checked.
pub async fn restore_server(config: &Config, recovery_file: &str) -> Result<String> {
    let recovery = Recovery::read(recovery_file)?;
    let file = config.database_url.strip_prefix("sqlite://").ok_or_else(|| {
        Error::conflict(
            "Restoring a server needs an install with SQLite. You can change to PostgreSQL \
             afterwards, with podnest-admin use-postgres.",
        )
    })?;
    let file = Path::new(file.split_once('?').map_or(file, |(file, _)| file));
    if file.exists() {
        let now = Db::connect(&config.database_url).await?;
        match instance_team(now.read()).await {
            Err(Error::Conflict { .. }) => {}
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(Error::conflict(
                    "This Podnest is already in use, so nothing was changed. Restore on a new \
                     install.",
                ));
            }
        }
    }

    let folder = own::work_folder(&config.data_dir)?;
    let key = folder.path().join("key");
    fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&key)?
        .write_all(recovery.key.as_bytes())?;
    let wrong_key = |_| Error::invalid("recovery file", "The key in the recovery file is damaged.");
    let secrets = SecretBox::load_or_create(&key).map_err(wrong_key)?;

    let found = download(&recovery, &secrets, folder.path()).await?;
    let new = folder.path().join("new.db");
    let report = {
        let db = &found.db;
        let adopted = adopt(db, &secrets).await?;
        let tx = db.begin_write().await?;
        let report = clean_up(&tx, &found, adopted).await?;
        tx.commit().await?;
        own::pack(&found.file, &new).await?;
        report
    };

    // The key first. If this stops in between, nobody has used this install yet, so the same
    // command works again.
    fs::File::open(&key)?.sync_all()?;
    fs::rename(&key, config.key_file())?;
    for end in ["-wal", "-shm"] {
        let mut old = file.as_os_str().to_owned();
        old.push(end);
        fs::remove_file(old).ok();
    }
    fs::File::open(&new)?.sync_all()?;
    fs::rename(&new, file)?;
    // Copies of the empty install, which must never be put back over this one.
    fs::remove_dir_all(file.with_file_name("copies")).ok();
    fs::File::open(&config.data_dir)?.sync_all()?;
    // Whoever has the setup link of the new install could otherwise make themselves its owner.
    match fs::remove_file(config.setup_token_file()) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(report.text(&found)),
    }
}

struct Found {
    db: Db,
    file: std::path::PathBuf,
    backup_id: String,
    size: u64,
    /// Newer ones that could not be used.
    damaged: usize,
}

/// The folder and the ID in the name of a file with a backup.
fn parse(name: &str) -> Option<(&str, &str)> {
    let (folder, file) = name.strip_suffix(".backup")?.rsplit_once('/')?;
    let (_, id) = file.split_once("Z-")?;
    created_at_ms(id)?;
    Some((folder, id))
}

/// Gets the newest backup of Podnest itself that can be opened and is sound.
async fn download(recovery: &Recovery, secrets: &SecretBox, folder: &Path) -> Result<Found> {
    let store = recovery.store()?;
    let mut files = store.list().await?;
    files.retain(|file| parse(&file.name).is_some_and(|(folder, _)| folder == OWN_FOLDER));
    files.sort_by(|a, b| parse(&b.name).map(|it| it.1).cmp(&parse(&a.name).map(|it| it.1)));
    if files.is_empty() {
        return Err(Error::conflict("No backup of Podnest itself was found in this place."));
    }
    let mut last = None;
    for (damaged, found) in files.iter().enumerate() {
        let Some((_, id)) = parse(&found.name) else { continue };
        let file = folder.join(format!("{id}.db"));
        // A store that does not answer is not a damaged file, so that ends it.
        let data = store.get(&found.name).await?;
        let opened = async {
            let mut data = seal::open(secrets, id, data).await?;
            let mut to = tokio::fs::File::create(&file).await?;
            tokio::io::copy(&mut data, &mut to).await.map_err(|error| {
                Error::conflict(format!("The backup could not be read: {error}"))
            })?;
            to.sync_all().await?;
            let db = Db::connect(&format!("sqlite://{}", file.display())).await?;
            check(&db).await?;
            Ok::<_, Error>(db)
        };
        match opened.await {
            Ok(db) => {
                let backup_id = id.to_owned();
                return Ok(Found { db, file, backup_id, size: found.size, damaged });
            }
            Err(error) => last = Some(error),
        }
        // It can be large, and the next one needs the room.
        for end in ["", "-wal", "-shm"] {
            fs::remove_file(folder.join(format!("{id}.db{end}"))).ok();
        }
    }
    let last = last.map(|error| error.public_message()).unwrap_or_default();
    Err(Error::conflict(format!(
        "None of the {} backups of Podnest can be opened with this recovery file. {last}",
        files.len()
    )))
}

async fn check(db: &Db) -> Result<()> {
    let sql = Statement::from_string(db.read().get_database_backend(), "PRAGMA integrity_check");
    let row = db.read().query_one_raw(sql).await?;
    let text: Option<String> = row.map(|row| row.try_get_by_index(0)).transpose()?;
    if text.as_deref() != Some("ok") {
        return Err(Error::conflict("The database in the backup is damaged."));
    }
    instance_team(db.read()).await.map(drop)
}

/// Backups that were made after that of Podnest itself, so it does not know them. Otherwise the
/// newest data of the apps would be left out.
async fn adopt(db: &Db, secrets: &SecretBox) -> Result<Vec<backups::ActiveModel>> {
    // One that was still open when the copy was made may be finished by now.
    let known: HashSet<String> = backups::Entity::find()
        .filter(backups::Column::State.is_not_in(OPEN))
        .all(db.read())
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let first_team = instance_team(db.read()).await?;
    let projects: HashMap<String, String> = projects::Entity::find()
        .all(db.read())
        .await?
        .into_iter()
        .map(|project| (project.id, project.team_id))
        .collect();
    let teams: HashMap<String, &String> = environments::Entity::find()
        .all(db.read())
        .await?
        .into_iter()
        .filter_map(|one| Some((one.id, projects.get(&one.project_id)?)))
        .collect();
    let services: HashMap<String, (String, Option<&String>)> = services::Entity::find()
        .all(db.read())
        .await?
        .into_iter()
        .map(|service| (service.slug, (service.id, teams.get(&service.environment_id).copied())))
        .collect();
    let plans = backup_plans::Entity::find().all(db.read()).await?;
    let mut new = Vec::new();
    for place in backup_stores::Entity::find().all(db.read()).await? {
        let files = async {
            let store = area::open(db.read(), secrets, &place).await?;
            Ok::<_, Error>((store.list().await?, store))
        };
        let (files, store) = match files.await {
            Ok(found) => found,
            // One place that is gone, such as a folder of the lost server, must not end it.
            Err(error) => {
                eprintln!("The place {} cannot be read: {error}", place.name);
                continue;
            }
        };
        for file in files {
            let Some((folder, id)) = parse(&file.name) else { continue };
            let (slug, part) = area::from_folder(folder);
            let (service, team) = match services.get(slug) {
                Some((id, team)) => (Some(id), *team),
                None => (None, (folder == OWN_FOLDER).then_some(&first_team)),
            };
            // Whoever runs a place chooses the names in it. Without this, a team could put its own
            // data into the database of another team.
            if known.contains(id) || team != Some(&place.team_id) {
                continue;
            }
            // Another install may use the same place.
            let Ok(data) = store.get(&file.name).await else { continue };
            if seal::open(secrets, id, data).await.is_err() {
                continue;
            }
            let plan = plans.iter().find(|plan| {
                plan.service_id.as_ref() == service
                    && plan.part.as_deref() == part
                    && plan.store_id == place.id
            });
            let made_at = created_at_ms(id).unwrap_or_default();
            new.push(backups::ActiveModel {
                id: Set(id.to_owned()),
                plan_id: Set(plan.map(|plan| plan.id.clone())),
                service_id: Set(service.cloned()),
                part: Set(part.map(str::to_owned)),
                store_id: Set(place.id.clone()),
                state: Set(BackupState::Done),
                size_bytes: Set(Some(file.size.try_into().unwrap_or(i64::MAX))),
                location: Set(Some(file.name.clone())),
                reason: Set(BackupReason::Schedule),
                expires_at: Set(plan.and_then(|plan| area::expiry(plan, made_at))),
                ..Default::default()
            });
        }
    }
    Ok(new)
}

#[derive(Default)]
struct Report {
    databases: usize,
    /// Those whose volumes are restored.
    files: usize,
    /// Those without any backup that can be used.
    empty: Vec<String>,
    /// Databases inside projects with a backup that is newer than what the project gets.
    by_hand: Vec<String>,
    apps: usize,
}

/// Makes the data fit a server that has nothing yet, and orders the rest of the work.
async fn clean_up(
    tx: &WriteTx,
    found: &Found,
    adopted: Vec<backups::ActiveModel>,
) -> Result<Report> {
    // They belong to a moment that is long over.
    jobs::Entity::delete_many()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    // When this copy was made, its own backup was still running.
    if let Some(row) = backups::Entity::find_by_id(&found.backup_id).one(&**tx).await? {
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Done);
        row.size_bytes = Set(Some(found.size.try_into().unwrap_or(i64::MAX)));
        row.update(&**tx).await?;
    }
    for row in adopted {
        if let Some(id) = row.id.try_as_ref() {
            backups::Entity::delete_by_id(id).exec(&**tx).await?;
        }
        row.insert(&**tx).await?;
    }
    // The others were never finished. Without the place of the file, because it is not known here
    // whether something is there, and `tidy` would delete it.
    backups::Entity::update_many()
        .col_expr(backups::Column::State, Expr::value(BackupState::Failed))
        .col_expr(backups::Column::Location, Expr::value(Option::<String>::None))
        .filter(backups::Column::State.is_in(OPEN))
        .exec(&**tx)
        .await?;
    let local = services::Entity::find()
        .filter(services::Column::ServerId.eq(LOCAL_SERVER))
        .all(&**tx)
        .await?;
    let ids: Vec<_> = local.iter().map(|service| service.id.clone()).collect();
    // The new disk has none of the old marks. With one saved, Podnest would take the empty disk for
    // a mistake and refuse to start.
    volumes::Entity::update_many()
        .col_expr(volumes::Column::MarkerId, Expr::value(Option::<String>::None))
        .filter(volumes::Column::ServiceId.is_in(ids))
        // For the folder of a database in an app, this is the ID of the database.
        .filter(volumes::Column::Kind.ne(VolumeKind::Database))
        .exec(&**tx)
        .await?;

    let mut report = Report::default();
    for service in local.into_iter().filter(|service| service.deleted_at.is_none()) {
        let runs = comes_back(&service)?;
        report.apps += usize::from(runs);
        let project = is_project(&service);
        let files = has_files(&service);
        if files && area::volumes_of(&**tx, &service.id).await?.is_empty() {
            continue;
        }
        if !files && databases::Settings::read(&service)?.stopped {
            report.empty.push(format!("{} (it is stopped)", service.name));
            continue;
        }
        let backup = newest_data(tx, &service.id).await?;
        if project {
            let since = backup.as_ref().map(|backup| &*backup.id);
            let parts = newer_parts(tx, &service.id, since).await?;
            report.by_hand.extend(parts.iter().map(|part| format!("{part} in {}", service.name)));
        }
        let Some(backup) = backup else {
            report.empty.push(service.name);
            continue;
        };
        let mut payload = json!({ "handler": RESTORE, "backup_id": backup.id, AFTER_LOSS: true });
        let id = service.id.clone();
        if backup.service_id.as_ref() != Some(&id) {
            payload["into"] = json!(id);
        }
        report.files += usize::from(files);
        report.databases += usize::from(!files);
        if project {
            payload[RUNS] = json!(runs);
            // It must not start with empty volumes, which many programs fill with something new.
            set_stopped(service, true).update(&**tx).await?;
        }
        order(tx, payload, Some(id)).await?;
    }
    order(tx, json!({ "handler": DEPLOY_AGAIN }), None).await?;
    Ok(report)
}

/// The backup that comes closest to what a service held at the end.
async fn newest_data(tx: &WriteTx, service_id: &str) -> Result<Option<backups::Model>> {
    let good = || {
        backups::Entity::find()
            .filter(backups::Column::State.eq(BackupState::Done))
            .filter(backups::Column::VerifyResult.is_null())
    };
    let mut rows = good()
        .filter(backups::Column::ServiceId.eq(service_id))
        // It is not all the data of the project, and needs the database to run.
        .filter(backups::Column::Part.is_null())
        // Somebody sent it. It is the data of the service only if it was restored.
        .filter(backups::Column::Reason.ne(BackupReason::Upload))
        .order_by_desc(backups::Column::Id)
        .all(&**tx)
        .await?;
    let Some(held) = area::held_data(&**tx, service_id).await? else {
        return Ok(rows.into_iter().next());
    };
    // Whatever is older was replaced by the restore, above all the copy from right before it.
    let newer = |row: &backups::Model| created_at_ms(&row.id).is_some_and(|at| at > held.at);
    if rows.first().is_some_and(newer) {
        return Ok(Some(rows.swap_remove(0)));
    }
    if let Some(row) = good().filter(backups::Column::Id.eq(&held.backup_id)).one(&**tx).await? {
        return Ok(Some(row));
    }
    // It is deleted by now.
    let wanted = rows.iter().position(|row| row.reason != BackupReason::BeforeRestore);
    Ok((!rows.is_empty()).then(|| rows.swap_remove(wanted.unwrap_or(0))))
}

/// The databases inside a project that have a backup made after this one.
async fn newer_parts(
    tx: &WriteTx,
    service_id: &str,
    since: Option<&str>,
) -> Result<BTreeSet<String>> {
    let rows = backups::Entity::find()
        .filter(backups::Column::ServiceId.eq(service_id))
        .filter(backups::Column::Part.is_not_null())
        .filter(backups::Column::State.eq(BackupState::Done))
        .filter(backups::Column::VerifyResult.is_null())
        .filter(backups::Column::Id.gt(since.unwrap_or_default()))
        .all(&**tx)
        .await?;
    Ok(rows.into_iter().filter_map(|row| row.part).collect())
}

async fn order(tx: &WriteTx, payload: serde_json::Value, group_key: Option<String>) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Restore,
        payload,
        server_id: LOCAL_SERVER.to_owned(),
        group_key,
        run_at_ms: 0,
    };
    queue::enqueue(tx, job).await.map(drop)
}

impl Report {
    fn text(&self, found: &Found) -> String {
        let made = created_at_ms(&found.backup_id).unwrap_or_default() / 1000;
        let made = OffsetDateTime::from_unix_timestamp(made).unwrap_or(OffsetDateTime::UNIX_EPOCH);
        let mut text = format!(
            "Podnest has its data of {} {:02}:{:02} UTC again. When it starts, it restores {} \
             databases and the files of {} apps and projects, and then deploys {} apps.",
            made.date(),
            made.hour(),
            made.minute(),
            self.databases,
            self.files,
            self.apps
        );
        if found.damaged > 0 {
            text += &format!("\n{} newer backups could not be opened.", found.damaged);
        }
        if !self.by_hand.is_empty() {
            text += &format!(
                "\nThese databases have a newer backup of their own. When their project runs again, \
                 restore it in the dashboard, under Backups: {}.",
                self.by_hand.join(", ")
            );
        }
        if !self.empty.is_empty() {
            text += &format!(
                "\nThese have no backup that can be restored now, so they start empty: {}.",
                self.empty.join(", ")
            );
        }
        text + "\nNow let your domains lead to this server."
    }
}

/// Whether an app or project was running. One that a person stopped must stay so.
fn comes_back(service: &services::Model) -> Result<bool> {
    let stopped = is_project(service) && StackSettings::read(&service.settings.0)?.stopped;
    Ok(service.kind != ServiceKind::Database && service.live_deploy_id.is_some() && !stopped)
}

async fn deploy_soon(cx: &Cx, tx: &WriteTx, go_live: &[String]) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Restore,
        payload: json!({ "handler": DEPLOY_AGAIN, "go_live": go_live }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: cx.clock.now_ms() + AGAIN_MS,
    };
    queue::enqueue(tx, job).await.map(drop)
}

impl Backups<'_> {
    /// Deploys every app that was live, when all databases have their data again.
    ///
    /// `go_live` has the deploys that this job made before, of apps whose new versions wait since a
    /// person went back to an earlier one. They become live here, and later ones still wait.
    pub(super) async fn deploy_again(&self, go_live: &[String]) -> Result<()> {
        let cx = &self.engine.cx;
        if !go_live.is_empty() {
            return self.go_live(go_live).await;
        }
        let db = cx.db.read();
        let open = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .filter(jobs::Column::GroupKey.is_not_null())
            .count(db)
            .await?;
        if open > 0 {
            let tx = cx.db.begin_write().await?;
            deploy_soon(cx, &tx, &[]).await?;
            return tx.commit().await;
        }
        let live = services::Entity::find()
            .filter(services::Column::ServerId.eq(LOCAL_SERVER))
            .filter(services::Column::DeletedAt.is_null())
            // One-click services only need images from a registry, so repair starts them.
            .filter(services::Column::Kind.is_in([ServiceKind::App, ServiceKind::Compose]))
            .filter(services::Column::LiveDeployId.is_not_null())
            .all(db)
            .await?;
        let (mut failed, mut waiting) = (Vec::new(), Vec::new());
        let without_files = self.without_files().await?;
        for service in live {
            if without_files.contains(&service.id) {
                failed.push(format!(
                    "{}: its files could not be restored, so it stays stopped. Restore a backup of it, \
                     then deploy it again and start it.",
                    service.name
                ));
                // Many programs fill empty volumes with something new.
                self.stay_off(&service.id).await?;
                continue;
            }
            if !comes_back(&service)? {
                continue;
            }
            let id = service.live_deploy_id.unwrap_or_default();
            let deploy = deploys::Entity::find_by_id(id).one(db).await?;
            let commit = deploy.and_then(|deploy| deploy.commit_sha);
            let mut again = CreateDeploy::new(&service.id, commit);
            // The app is down.
            again.at_any_time = true;
            match run(cx, &Actor::system("restore-server"), again).await {
                Ok(Outcome::Done { value, .. }) if service.auto_deploy_paused_at.is_some() => {
                    waiting.push(value.id);
                }
                Ok(_) => {}
                Err(error) => failed.push(format!("{}: {}", service.name, error.public_message())),
            }
        }
        if !waiting.is_empty() {
            let tx = cx.db.begin_write().await?;
            deploy_soon(cx, &tx, &waiting).await?;
            tx.commit().await?;
        }
        if failed.is_empty() {
            return Ok(());
        }
        Err(Error::conflict(format!("Not every app could be deployed. {}", failed.join(" "))))
    }

    /// The services whose data did not come back.
    async fn without_files(&self) -> Result<HashSet<String>> {
        let failed = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::State.eq(JobState::Failed))
            .all(self.engine.cx.db.read())
            .await?;
        let after_loss = failed.into_iter().filter(|job| job.payload.0[AFTER_LOSS] == true);
        Ok(after_loss.filter_map(|job| job.group_key).collect())
    }

    async fn go_live(&self, ids: &[String]) -> Result<()> {
        let cx = &self.engine.cx;
        let mut open = Vec::new();
        for id in ids {
            let deploy = deploys::Entity::find_by_id(id).one(cx.db.read()).await?;
            // The person sees why one failed in the list of deploys.
            let Some(deploy) = deploy else { continue };
            match deploy.state {
                state if RUNNING.contains(&state) => open.push(id.clone()),
                DeployState::Ready if !self.newer_is_live(&deploy).await? => {
                    let back = Rollback { deploy_id: id.clone() };
                    // Such as when a person chose a version meanwhile.
                    if let Err(error) = run(cx, &Actor::system("restore-server"), back).await {
                        tracing::warn!("{id} does not go live: {error}");
                    }
                }
                _ => {}
            }
        }
        if open.is_empty() {
            return Ok(());
        }
        let tx = cx.db.begin_write().await?;
        deploy_soon(cx, &tx, &open).await?;
        tx.commit().await
    }

    /// Such as when a person let new versions go live again meanwhile.
    async fn newer_is_live(&self, deploy: &deploys::Model) -> Result<bool> {
        let db = self.engine.cx.db.read();
        let service = services::Entity::find_by_id(&deploy.service_id).one(db).await?;
        let Some(live) = service.and_then(|service| service.live_deploy_id) else {
            return Ok(false);
        };
        let live = deploys::Entity::find_by_id(live).one(db).await?;
        Ok(live.is_some_and(|live| live.number > deploy.number))
    }
}
