//! The server is lost for good, and everything comes back on a new one. The second part needs
//! Docker.

mod world;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use podnest_actions::{
    Actor, Cx, LOCAL_SERVER, Outcome,
    areas::{
        backups::{
            ChangePlan, CreateBackup, CreatePlan, CreateStore, DeletePlan, Fields, OWN_FOLDER,
            PODNEST, PlanEdit, Recovery, Schedule, hold_data, recovery, store_problems,
        },
        compose::{CreateCompose, Stack, StartCompose, StopCompose},
        databases::{CreateDatabase, NewDatabase},
        deploys::{CreateDeploy, Rollback},
        notifications::CreateNotificationTarget,
        projects::CreateProject,
        volumes::CreateVolume,
    },
    run as act,
    testing::Team,
};
use podnest_core::{Config, Secret, SecretBox, new_id};
use podnest_db::{
    Db,
    entities::{
        alerts, backup_stores, backups, deploys, environments, jobs, projects, services, volumes,
    },
    kinds::{
        AlertState, BackupReason, BackupState, JobKind, JobState, ServiceKind, StoreKind,
        VolumeKind,
    },
    queue::{self, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine,
    backups::{Backups, recovery_file, restore_server},
    build::Builder,
    host::LocalHost,
    routes::Caddy,
};
use serde_json::{Value, json};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};
use world::{World, docker, run, runs};

/// A Compose project with one container.
const SITE: &str = "services: { web: { image: 'busybox:1.37', init: true, expose: [80], \
                    command: httpd -f -h /www, volumes: ['www:/www'] } }\nvolumes: { www: {} }";
const PASSWORD: &str = "p%41s's\"$w/@:#?";

/// An install without Docker, with a folder for its backups.
struct Install {
    engine: Arc<Engine>,
    team: Team,
    places: PathBuf,
    store: String,
    _folder: tempfile::TempDir,
}

fn new_install(folder: &Path) -> Config {
    let data_dir = folder.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    Config {
        database_url: format!("sqlite://{}/podnest.db", data_dir.display()),
        data_dir,
        caddy_socket: folder.join("caddy.sock"),
        ..Config::default()
    }
}

async fn add_store(cx: &Cx, team: &Team, folder: &Path) -> String {
    fs::create_dir_all(folder).unwrap();
    let settings = Fields::from([("folder".into(), Some(Secret::from(folder.to_str().unwrap())))]);
    let new = CreateStore::new(team.id.clone(), StoreKind::Local, "places".into(), settings);
    done(cx, &team.owner, new).await.id
}

async fn done<A: podnest_actions::Action>(cx: &Cx, actor: &Actor, action: A) -> A::Output {
    match act(cx, actor, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// A plan for Podnest itself, and a store outside the server that is only named, never used.
async fn plan_outside(cx: &Cx, team: &Team) -> String {
    let settings = [
        ("url", "https://s3.example.com"),
        ("bucket", "copies"),
        ("region", "eu"),
        ("access_key", "id"),
        ("secret_key", "very-secret"),
    ];
    let settings = settings.iter().map(|(name, text)| ((*name).into(), Some(Secret::from(*text))));
    let new = CreateStore::new(team.id.clone(), StoreKind::S3, "Far".into(), settings.collect());
    let store = done(cx, &team.owner, new).await.id;
    let plan = |store| CreatePlan::new(PODNEST.into(), store, "0 3 * * *".into(), None, None, None);
    done(cx, &team.owner, plan(store.clone())).await;
    store
}

/// The recovery file as it is, but leading to a folder of this machine.
fn lead_to(text: &str, folder: &Path) -> String {
    let start = text.find('{').unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text[start..]).unwrap();
    json["place"] = "local".into();
    json["settings"] = serde_json::json!({ "folder": folder });
    format!("{}{json}", &text[..start])
}

impl Install {
    async fn new(db: Db) -> Self {
        Self::at(db, None).await
    }

    async fn at(db: Db, dashboard_domain: Option<String>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let config = Config { dashboard_domain, ..new_install(folder.path()) };
        let (mut cx, team) = Team::new(db).await;
        cx.secrets = Arc::new(SecretBox::load_or_create(&config.key_file()).unwrap());
        let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config));
        let caddy = Caddy::new(config.caddy_socket.clone());
        let builder = Builder::new("podnest-test-own", std::time::Duration::from_secs(1)).unwrap();
        let places = folder.path().join("places");
        let store = add_store(&cx, &team, &places).await;
        let engine = Arc::new(Engine::new(cx, config, host, caddy, Arc::new(builder)));
        Self { engine, team, places, store, _folder: folder }
    }

    fn cx(&self) -> &Cx {
        &self.engine.cx
    }

    async fn project(&self, name: &str) {
        done(self.cx(), &self.team.owner, CreateProject::new(&self.team.id, name)).await;
    }

    async fn backup(&self) -> backups::Model {
        let new = CreateBackup::new(PODNEST, &self.store);
        let id = done(self.cx(), &self.team.owner, new).await.id;
        Backups::new(&self.engine).make(&id, &CancellationToken::new()).await.unwrap();
        self.row(&id).await
    }

    async fn row(&self, id: &str) -> backups::Model {
        backups::Entity::find_by_id(id).one(self.cx().db.read()).await.unwrap().unwrap()
    }

    fn file(&self, row: &backups::Model) -> PathBuf {
        self.places.join(row.location.as_ref().unwrap())
    }

    async fn recovery_file(&self) -> String {
        plan_outside(self.cx(), &self.team).await;
        let text = recovery_file(&self.engine.config, self.cx()).await.unwrap();
        lead_to(&text, &self.places)
    }
}

async fn projects(config: &Config) -> Vec<String> {
    let db = Db::connect(&config.database_url).await.unwrap();
    let rows = projects::Entity::find().order_by_asc(projects::Column::Name);
    rows.all(db.read()).await.unwrap().into_iter().map(|row| row.name).collect()
}

#[tokio::test]
async fn podnest_comes_back_on_a_new_server() {
    both(|db| async move {
        let old = Install::new(db).await;
        old.project("First").await;
        let file = old.recovery_file().await;
        old.backup().await;
        // An app with a volume of its own, and the folder of a database.
        let cx = old.cx();
        let place = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        let tx = cx.db.begin_write().await.unwrap();
        let app = services::ActiveModel {
            id: Set("svc_app".into()),
            environment_id: Set(place),
            server_id: Set(LOCAL_SERVER.into()),
            kind: Set(ServiceKind::App),
            name: Set("App".into()),
            slug: Set("app".into()),
            settings: Set(Json(serde_json::json!({}))),
            ..Default::default()
        };
        services::Entity::insert(app).exec_without_returning(&*tx).await.unwrap();
        for (kind, marker) in [(VolumeKind::Volume, "mark"), (VolumeKind::Database, "svc_notes")] {
            let row = volumes::ActiveModel {
                id: Set(new_id("vol")),
                service_id: Set("svc_app".into()),
                name: Set(marker.into()),
                mount_path: Set(format!("/{marker}")),
                kind: Set(kind),
                marker_id: Set(Some(marker.into())),
                ..Default::default()
            };
            volumes::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        old.project("Second").await;
        let made = old.backup().await;
        assert_eq!((made.state, made.service_id.as_ref()), (BackupState::Done, None));
        assert!(made.location.as_ref().unwrap().starts_with(OWN_FOLDER));
        let bytes = fs::read(old.file(&made)).unwrap();
        assert!(!bytes.windows(6).any(|part| part == b"SQLite" || part == b"Second"));
        // Nothing is left behind in the data folder.
        let left = fs::read_dir(&old.engine.config.data_dir).unwrap().flatten();
        let left: Vec<_> = left.map(|one| one.file_name()).collect();
        assert!(
            !left.iter().any(|name| name.to_string_lossy().starts_with(".backup-")),
            "{left:?}"
        );

        let folder = tempfile::tempdir().unwrap();
        let new = new_install(folder.path());
        // As the installer and the first start leave it.
        drop(Db::connect(&new.database_url).await.unwrap());
        SecretBox::load_or_create(&new.key_file()).unwrap();
        fs::write(new.setup_token_file(), "token").unwrap();
        let text = restore_server(&new, &file).await.unwrap();
        assert!(text.starts_with("Podnest has its data of 20"), "{text}");
        assert_eq!(projects(&new).await, ["First", "Second"]);
        assert!(!new.setup_token_file().exists());
        assert_eq!(fs::metadata(new.key_file()).unwrap().permissions().mode() & 0o777, 0o600);

        let secrets = SecretBox::load_or_create(&new.key_file()).unwrap();
        let db = Db::connect(&new.database_url).await.unwrap();
        for store in backup_stores::Entity::find().all(db.read()).await.unwrap() {
            podnest_actions::areas::backups::settings(&secrets, &store).unwrap();
        }
        // The new disk has no marks, but the app still knows its database.
        let rows = volumes::Entity::find().order_by_asc(volumes::Column::Id).all(db.read()).await;
        let markers: Vec<_> = rows.unwrap().into_iter().map(|row| row.marker_id).collect();
        assert_eq!(markers, [None, Some("svc_notes".to_owned())]);
        // The backup that was used was still running in its own copy.
        let rows = backups::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.state == BackupState::Done), "{rows:?}");

        // It is in use now, so a second time changes nothing.
        let error = restore_server(&new, &file).await.unwrap_err().public_message();
        assert!(error.contains("already in use"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_damaged_newest_backup_is_passed_over_and_a_wrong_key_changes_nothing() {
    both(|db| async move {
        let old = Install::new(db).await;
        old.project("First").await;
        let file = old.recovery_file().await;
        old.backup().await;
        old.project("Second").await;
        let newest = old.backup().await;
        let mut bytes = fs::read(old.file(&newest)).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        fs::write(old.file(&newest), bytes).unwrap();

        let folder = tempfile::tempdir().unwrap();
        let new = new_install(folder.path());
        let own = SecretBox::load_or_create(&new.key_file()).unwrap();
        drop(own);
        let key = fs::read(new.key_file()).unwrap();
        fs::write(new.setup_token_file(), "token").unwrap();

        // The right place, but the key of another install.
        let start = file.find('{').unwrap();
        let mut other: serde_json::Value = serde_json::from_str(&file[start..]).unwrap();
        other["key"] = String::from_utf8(key.clone()).unwrap().trim().into();
        let error = restore_server(&new, &other.to_string()).await.unwrap_err().public_message();
        assert!(error.contains("None of the 2 backups"), "{error}");
        for wrong in ["", "{}", "hello", &file[..file.len() - 20]] {
            let error = restore_server(&new, wrong).await.unwrap_err().public_message();
            assert!(error.contains("not a complete recovery file"), "{error}");
        }
        assert_eq!(fs::read(new.key_file()).unwrap(), key);
        assert!(new.setup_token_file().exists());
        assert!(!new.data_dir.join("podnest.db").exists());

        let text = restore_server(&new, &file).await.unwrap();
        assert!(text.contains("1 newer backups could not be opened"), "{text}");
        assert_eq!(projects(&new).await, ["First"]);
    })
    .await;
}

#[tokio::test]
async fn an_unfinished_backup_never_loses_a_file_that_is_there() {
    both(|db| async move {
        let old = Install::new(db).await;
        let file = old.recovery_file().await;
        let first = old.backup().await;
        // In the newest copy, this one looks as if it still runs. Its file is complete.
        let tx = old.cx().db.begin_write().await.unwrap();
        let mut row = first.clone().into_active_model();
        row.state = Set(BackupState::Running);
        row.update(&*tx).await.unwrap();
        // And of this one, there is no file.
        let lost = backups::ActiveModel {
            id: Set(new_id("bak")),
            store_id: Set(old.store.clone()),
            state: Set(BackupState::Running),
            reason: Set(BackupReason::Schedule),
            location: Set(Some(format!("{OWN_FOLDER}/lost.backup"))),
            ..Default::default()
        };
        let lost = lost.insert(&*tx).await.unwrap().id;
        tx.commit().await.unwrap();
        old.backup().await;

        let folder = tempfile::tempdir().unwrap();
        let new = new_install(folder.path());
        // engine copies its database next to it, also while nobody has set it up.
        let copies = new.data_dir.join("copies");
        fs::create_dir(&copies).unwrap();
        restore_server(&new, &file).await.unwrap();
        assert!(!copies.exists());
        let db = Db::connect(&new.database_url).await.unwrap();
        let row =
            async |id: &str| backups::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
        assert_eq!(row(&first.id).await.state, BackupState::Done);
        assert_eq!(row(&first.id).await.location, first.location);
        let lost = row(&lost).await;
        assert_eq!((lost.state, lost.location), (BackupState::Failed, None));
    })
    .await;
}

#[tokio::test]
async fn it_says_what_is_missing_for_a_recovery() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (cx, config) = (install.cx(), &install.engine.config);
        let state = async || recovery(cx.db.read()).await.unwrap();
        // A copy on the same server is lost with it.
        let plan = CreatePlan::new(
            PODNEST.into(),
            install.store.clone(),
            "0 3 * * *".into(),
            None,
            None,
            None,
        );
        done(cx, &install.team.owner, plan).await;
        assert_eq!(state().await, Recovery::NoBackup);
        let error = recovery_file(config, cx).await.unwrap_err().public_message();
        assert!(error.contains("outside this server"), "{error}");

        let store = plan_outside(cx, &install.team).await;
        // A plan alone brings nothing back.
        assert_eq!(state().await, Recovery::NoBackup);
        let made = done(cx, &install.team.owner, CreateBackup::new(PODNEST, &store)).await.id;
        assert_eq!(state().await, Recovery::NoBackup);
        let tx = cx.db.begin_write().await.unwrap();
        let mut row = install.row(&made).await.into_active_model();
        row.state = Set(BackupState::Done);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state().await, Recovery::NoFile);
        let text = recovery_file(config, cx).await.unwrap();
        assert!(text.starts_with("# Podnest recovery file of this server, made on 20"), "{text}");
        assert!(text.contains("KEEP IT SECRET") && text.contains("very-secret"));
        assert!(matches!(state().await, Recovery::Ready { made_at } if made_at > 0));

        let tx = cx.db.begin_write().await.unwrap();
        let row = backup_stores::Entity::find_by_id(&store).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        let sealed = cx.secrets.seal(b"{}", &format!("backup_stores:{store}")).unwrap();
        row.settings_sealed = Set(sealed.into());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state().await, Recovery::OldFile);
    })
    .await;
}

/// The newest backup is often the copy from right before a restore, with the data that somebody did
/// not want any more.
#[tokio::test]
async fn a_lost_server_gets_the_data_that_was_restored_last() {
    both(|db| async move {
        let old = Install::new(db).await;
        let cx = old.cx();
        let project = CreateProject::new(&old.team.id, "Shop");
        done(cx, &old.team.owner, project).await;
        let place = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        let database = async |name: &str| {
            let new = NewDatabase {
                environment_id: place.clone(),
                server_id: LOCAL_SERVER.into(),
                name: name.into(),
                engine: "postgres".into(),
                password: Some(Secret::from(PASSWORD)),
                ..Default::default()
            };
            done(cx, &old.team.owner, CreateDatabase::new(new).unwrap()).await.id
        };
        let made = async |service: &str, reason: BackupReason| {
            sleep(Duration::from_millis(3)).await;
            let id = new_id("bak");
            let row = backups::ActiveModel {
                id: Set(id.clone()),
                service_id: Set(Some(service.to_owned())),
                store_id: Set(old.store.clone()),
                state: Set(BackupState::Done),
                location: Set(Some(format!("none/{id}.backup"))),
                reason: Set(reason),
                ..Default::default()
            };
            let tx = cx.db.begin_write().await.unwrap();
            backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            id
        };
        let restored = async |service: &str, backup: &str| {
            sleep(Duration::from_millis(3)).await;
            let tx = cx.db.begin_write().await.unwrap();
            hold_data(&tx, service, backup).await.unwrap();
            tx.commit().await.unwrap();
        };
        let mut wanted = Vec::new();

        let one = database("restored").await;
        let kept = made(&one, BackupReason::Manual).await;
        made(&one, BackupReason::BeforeRestore).await;
        restored(&one, &kept).await;
        wanted.push((one, kept.clone(), false));

        let two = database("backed up since").await;
        let first = made(&two, BackupReason::Manual).await;
        made(&two, BackupReason::BeforeRestore).await;
        restored(&two, &first).await;
        wanted.push((two.clone(), made(&two, BackupReason::Schedule).await, false));

        // The restore did not work, so this is still the data.
        let three = database("not restored").await;
        made(&three, BackupReason::Manual).await;
        wanted.push((three.clone(), made(&three, BackupReason::BeforeRestore).await, false));

        let four = database("from another").await;
        made(&four, BackupReason::BeforeRestore).await;
        restored(&four, &kept).await;
        wanted.push((four, kept, true));

        let five = database("deleted since").await;
        let older = made(&five, BackupReason::Manual).await;
        made(&five, BackupReason::BeforeRestore).await;
        restored(&five, "bak_gone").await;
        wanted.push((five, older, false));

        // One database inside a project is not all its data, and it can only be restored while the
        // project runs.
        let site = done(cx, &old.team.owner, CreateCompose::new(&place, "site", Stack::new(SITE)));
        let site = site.await.id;
        let volume = volumes::ActiveModel {
            id: Set(new_id("vol")),
            service_id: Set(site.clone()),
            name: Set("www".into()),
            mount_path: Set("/www".into()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        };
        let part_of = async |service: &str, part: &str| {
            let id = made(service, BackupReason::Schedule).await;
            let mut row = old.row(&id).await.into_active_model();
            row.part = Set(Some(part.to_owned()));
            let tx = cx.db.begin_write().await.unwrap();
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let tx = cx.db.begin_write().await.unwrap();
        volumes::Entity::insert(volume).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        part_of(&site, "older").await;
        let files = made(&site, BackupReason::Schedule).await;
        part_of(&site, "newer").await;
        wanted.push((site.clone(), files, false));
        // A file that somebody sent is the data only if it was restored.
        let six = database("file restored").await;
        made(&six, BackupReason::Manual).await;
        let sent = made(&six, BackupReason::Upload).await;
        made(&six, BackupReason::BeforeRestore).await;
        restored(&six, &sent).await;
        made(&six, BackupReason::Upload).await;
        wanted.push((six, sent, false));

        let file = old.recovery_file().await;
        old.backup().await;
        // Podnest's own copy does not know this one.
        let late = old.file(&old.backup().await);
        let named = old.places.join("site.db.late");
        fs::create_dir_all(&named).unwrap();
        fs::rename(&late, named.join(late.file_name().unwrap())).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let new = new_install(folder.path());
        let text = restore_server(&new, &file).await.unwrap();
        assert!(text.contains("under Backups: late in site, newer in site."), "{text}");
        let db = Db::connect(&new.database_url).await.unwrap();
        let of_site = backups::Entity::find().filter(backups::Column::ServiceId.eq(&site));
        let parts = of_site.order_by_asc(backups::Column::Id).all(db.read()).await.unwrap();
        let parts: Vec<_> = parts.iter().map(|row| row.part.as_deref()).collect();
        assert_eq!(parts, [Some("older"), None, Some("newer"), Some("late")]);
        for (service, backup, into) in wanted {
            let job = jobs::Entity::find()
                .filter(jobs::Column::GroupKey.eq(&service))
                .filter(jobs::Column::Kind.eq(JobKind::Restore))
                .one(db.read())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(job.payload.0["backup_id"], *backup);
            assert_eq!(job.payload.0["into"] == *service, into, "{:?}", job.payload.0);
        }
    })
    .await;
}

/// Another team cannot put its own data into a database of this one, by naming a file in its own
/// place like a backup of that database.
#[tokio::test]
async fn a_place_of_another_team_gives_nothing_to_this_one() {
    both(|db| async move {
        let old = Install::new(db).await;
        let cx = old.cx();
        let project = CreateProject::new(&old.team.id, "Shop");
        let project = done(cx, &old.team.owner, project).await.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let new = NewDatabase {
            environment_id: environment.id,
            server_id: LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            password: Some(Secret::from(PASSWORD)),
            ..Default::default()
        };
        let service = done(cx, &old.team.owner, CreateDatabase::new(new).unwrap()).await.id;
        let slug = services::Entity::find_by_id(&service).one(cx.db.read()).await.unwrap();
        let slug = slug.unwrap().slug;

        let other = Team::add(cx, "other").await;
        let theirs = old.places.with_extension("theirs");
        let store = add_store(cx, &old.team, &theirs).await;
        let tx = cx.db.begin_write().await.unwrap();
        let row = backup_stores::Entity::find_by_id(&store).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.team_id = Set(other.id.clone());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let file = old.recovery_file().await;
        old.backup().await;
        // A good file of this install, which the first backup does not know.
        let newest = old.backup().await;
        let from = old.file(&newest);
        fs::create_dir_all(theirs.join(&slug)).unwrap();
        fs::rename(&from, theirs.join(&slug).join(from.file_name().unwrap())).unwrap();

        let folder = tempfile::tempdir().unwrap();
        let new = new_install(folder.path());
        let text = restore_server(&new, &file).await.unwrap();
        assert!(text.contains("it restores 0 databases"), "{text}");
        let db = Db::connect(&new.database_url).await.unwrap();
        let rows = backups::Entity::find().all(db.read()).await.unwrap();
        assert!(rows.iter().all(|row| row.store_id != store), "{rows:?}");
    })
    .await;
}

/// The service was deleted for good while its backup still waited.
#[tokio::test]
async fn a_backup_of_a_removed_service_never_becomes_one_of_podnest() {
    both(|db| async move {
        let old = Install::new(db).await;
        let tx = old.cx().db.begin_write().await.unwrap();
        let row = backups::ActiveModel {
            id: Set(new_id("bak")),
            store_id: Set(old.store.clone()),
            state: Set(BackupState::Queued),
            reason: Set(BackupReason::Manual),
            ..Default::default()
        };
        let id = row.insert(&*tx).await.unwrap().id;
        tx.commit().await.unwrap();
        let made = Backups::new(&old.engine).make(&id, &CancellationToken::new()).await;
        assert!(made.is_err(), "{:?}", old.row(&id).await);
    })
    .await;
}

/// The messages that wait to be sent.
async fn notices(cx: &Cx) -> Vec<Value> {
    let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id).all(cx.db.read()).await;
    let notices = jobs.unwrap().into_iter().map(|job| job.payload.0["notice"].clone());
    notices.filter(|notice| !notice.is_null()).collect()
}

async fn told(cx: &Cx) -> Vec<String> {
    let title = |notice: Value| notice["title"].as_str().unwrap().to_owned();
    notices(cx).await.into_iter().map(title).collect()
}

/// A place that hears about everything.
async fn hears(install: &Install) {
    let settings =
        Fields::from([("url".into(), Some(Secret::from("https://hooks.example.com/x")))]);
    let target = CreateNotificationTarget::new(
        install.team.id.clone(),
        "webhook".into(),
        "Hook".into(),
        settings.into_iter().collect(),
        vec!["*".into()],
    );
    done(install.cx(), &install.team.owner, target).await;
}

#[tokio::test]
async fn the_team_hears_once_that_planned_backups_fail_and_when_they_work_again() {
    both(|db| async move {
        let install = Install::at(db, Some("podnest.test".into())).await;
        let cx = install.cx();
        hears(&install).await;
        let (service, store) = (PODNEST.into(), install.store.clone());
        let plan = CreatePlan::new(service, store, "0 3 * * *".into(), None, None, None);
        done(cx, &install.team.owner, plan).await;
        let day = async || {
            install.team.clock.advance(std::time::Duration::from_secs(24 * 60 * 60));
            let backups = Backups::new(&install.engine);
            backups.start_due().await.unwrap();
            let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
            let newest = rows.one(cx.db.read()).await.unwrap().unwrap();
            backups.make(&newest.id, &CancellationToken::new()).await.is_ok()
        };
        assert!(day().await);
        assert!(told(cx).await.is_empty());
        let away = install.places.with_extension("away");
        fs::rename(&install.places, &away).unwrap();
        assert!(!day().await);
        assert!(!day().await);
        assert_eq!(told(cx).await, ["The backup of Podnest failed"]);
        fs::rename(&away, &install.places).unwrap();
        assert!(day().await);
        assert!(day().await);
        let both = ["The backup of Podnest failed", "The backup of Podnest works again"];
        assert_eq!(told(cx).await, both);
        for notice in notices(cx).await {
            assert_eq!(notice["url"], "https://podnest.test/backups");
            assert_eq!(notice["facts"], json!([]), "it belongs to no project");
        }
    })
    .await;
}

/// Something outside waits for the call, and tells people when it does not come.
#[tokio::test]
async fn a_plan_calls_its_address_only_after_a_good_backup() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let install = Install::at(db, None).await;
        let (cx, owner) = (install.cx(), &install.team.owner);
        let outside = MockServer::start().await;
        let calls = async || outside.received_requests().await.unwrap().len();
        // The first connection is lost, and one that fails is tried again.
        let lost = Mock::given(method("GET")).respond_with(ResponseTemplate::new(503));
        lost.up_to_n_times(1).mount(&outside).await;
        let good = Mock::given(method("GET")).and(path("/ping/token"));
        good.respond_with(ResponseTemplate::new(200)).mount(&outside).await;

        let url = |url: String| Some(Secret::from(url));
        let plan = CreatePlan::new(
            PODNEST.into(),
            install.store.clone(),
            "0 3 * * *".into(),
            None,
            None,
            None,
        )
        .calling(url(format!("{}/ping/token", outside.uri())));
        let plan = done(cx, owner, plan).await.id;
        let backups = Backups::new(&install.engine);
        let day = async || {
            install.team.clock.advance(Duration::from_secs(24 * 60 * 60));
            backups.start_due().await.unwrap();
            let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
            let newest = rows.one(cx.db.read()).await.unwrap().unwrap();
            backups.make(&newest.id, &CancellationToken::new()).await.is_ok()
        };
        assert!(day().await);
        assert_eq!(calls().await, 2);

        // By hand is not by the plan, and a failed one is not good.
        install.backup().await;
        let away = install.places.with_extension("away");
        fs::rename(&install.places, &away).unwrap();
        assert!(!day().await);
        fs::rename(&away, &install.places).unwrap();
        assert_eq!(calls().await, 2);

        // Nobody is there, and the backup is good all the same.
        let gone = "http://127.0.0.1:9/ping".to_owned();
        let edit = PlanEdit { call_url: url(gone), ..Default::default() };
        done(cx, owner, ChangePlan { id: plan, edit }).await;
        assert!(day().await);
        assert_eq!(calls().await, 2);
    })
    .await;
}

/// One plan here, one away. A good backup on the server says nothing about the other place.
#[tokio::test]
async fn only_the_plan_that_failed_can_say_that_it_works_again() {
    both(|db| async move {
        let install = Install::at(db, None).await;
        let (cx, owner) = (install.cx(), &install.team.owner);
        hears(&install).await;
        let folder = tempfile::tempdir().unwrap();
        let places = folder.path().join("away");
        let away = add_store(cx, &install.team, &places).await;
        let plan = async |store: &str| {
            let (service, store) = (PODNEST.into(), store.to_owned());
            let plan = CreatePlan::new(service, store, "0 3 * * *".into(), None, None, None);
            done(cx, owner, plan).await.id
        };
        let (_here, there) = (plan(&install.store).await, plan(&away).await);
        let backups = Backups::new(&install.engine);
        let day = async || {
            install.team.clock.advance(Duration::from_secs(24 * 60 * 60));
            backups.start_due().await.unwrap();
            let open = backups::Column::State.eq(BackupState::Queued);
            let rows = backups::Entity::find().filter(open).order_by_desc(backups::Column::Id);
            let rows = rows.all(cx.db.read()).await.unwrap();
            assert_eq!(rows.len(), 2);
            for row in rows {
                backups.make(&row.id, &CancellationToken::new()).await.ok();
            }
        };
        let gone = places.with_extension("gone");
        fs::rename(&places, &gone).unwrap();
        day().await;
        day().await;
        let by_hand = CreateBackup::new(PODNEST, &install.store);
        let by_hand = done(cx, owner, by_hand).await.id;
        backups.make(&by_hand, &CancellationToken::new()).await.unwrap();
        assert_eq!(told(cx).await, ["The backup of Podnest failed"]);

        let open = async || {
            let open = alerts::Column::State.eq(AlertState::Open);
            let rows = alerts::Entity::find().filter(open).all(cx.db.read()).await.unwrap();
            rows.into_iter().map(|alert| alert.rule).collect::<Vec<_>>()
        };
        assert_eq!(open().await, [format!("backup.failed::{there}")]);
        fs::rename(&gone, &places).unwrap();
        day().await;
        let both = ["The backup of Podnest failed", "The backup of Podnest works again"];
        assert_eq!(told(cx).await, both);
        assert!(open().await.is_empty());

        // Nothing would ever close the alert of a plan that is gone, or one from before.
        fs::rename(&places, &gone).unwrap();
        day().await;
        let tx = cx.db.begin_write().await.unwrap();
        let old = alerts::Entity::find().one(&*tx).await.unwrap().unwrap();
        let mut old = old.into_active_model().reset_all();
        old.id = Set(new_id("alr"));
        old.rule = Set("backup.failed".into());
        old.state = Set(AlertState::Open);
        old.insert(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(open().await.len(), 2);
        backups.tidy().await.unwrap();
        assert_eq!(open().await, [format!("backup.failed::{there}")]);
        done(cx, owner, DeletePlan { id: there }).await;
        backups.tidy().await.unwrap();
        assert!(open().await.is_empty());
        assert_eq!(told(cx).await.len(), 3, "nobody is told that it works");
    })
    .await;
}

/// Each try takes an app offline, so there is only one more, and only soon.
#[tokio::test]
async fn a_failed_backup_of_files_is_tried_only_once_more() {
    const MINUTE: u64 = 60;
    both(|db| async move {
        let install = Install::at(db, None).await;
        let (cx, owner, clock) = (install.cx(), &install.team.owner, &install.team.clock);
        install.project("Shop").await;
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        let mut stack = Stack::new(SITE);
        stack.web = Vec::new();
        let id = done(cx, owner, CreateCompose::new(&environment.id, "site", stack)).await.id;
        // A deploy would make it.
        let volume = volumes::ActiveModel {
            id: Set(new_id("vol")),
            service_id: Set(id.clone()),
            name: Set("www".into()),
            mount_path: Set("/www".into()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        };
        let tx = cx.db.begin_write().await.unwrap();
        volumes::Entity::insert(volume).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let store = install.store.clone();
        let plan = CreatePlan::new(id, store, "0 3 * * *".into(), None, None, None);
        done(cx, owner, plan.offline(true)).await;
        let backups = Backups::new(&install.engine);
        // Starts what is due after so many minutes, and lets it fail after it took some minutes.
        let after = async |minutes: u64, took: u64| {
            clock.advance(Duration::from_secs(minutes * MINUTE));
            backups.start_due().await.unwrap();
            let open = jobs::Column::State.eq(JobState::Waiting);
            let kind = jobs::Column::Kind.eq(JobKind::Backup);
            let jobs = jobs::Entity::find().filter(open).filter(kind);
            let Some(job) = jobs.one(cx.db.read()).await.unwrap() else { return false };
            let began = podnest_core::Clock::now_ms(&**clock);
            clock.advance(Duration::from_secs(took * MINUTE));
            let tx = cx.db.begin_write().await.unwrap();
            let row = backups::ActiveModel {
                id: Set(job.payload.0["backup_id"].as_str().unwrap().to_owned()),
                state: Set(BackupState::Failed),
                ..Default::default()
            };
            row.update(&*tx).await.unwrap();
            let mut job = job.into_active_model();
            job.state = Set(JobState::Failed);
            job.claimed_at = Set(Some(began));
            job.finished_at = Set(Some(podnest_core::Clock::now_ms(&**clock)));
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            true
        };
        let forget = async || {
            let tx = cx.db.begin_write().await.unwrap();
            backups::Entity::delete_many().exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let schedule = Schedule::parse("0 3 * * *", "UTC").unwrap();
        let now = podnest_core::Clock::now_ms(&**clock);
        let first = (schedule.after(now).unwrap() - now) as u64 / 1000 / MINUTE + 1;
        assert!(after(first, 1).await);
        // IDs have the real time, which is before the planned one. Without this it is due again.
        late(cx, clock).await;
        assert!(!after(9, 1).await);
        assert!(after(1, 1).await);
        late(cx, clock).await;
        assert!(!after(10, 1).await);
        assert!(!after(60, 1).await);

        for (took, wait) in [(11, 10), (1, 71)] {
            forget().await;
            assert!(after(24 * 60, took).await);
            late(cx, clock).await;
            assert!(!after(wait, 1).await, "{took} {wait}");
        }
    })
    .await;
}

/// Gives the newest backup and its job an ID of now, by the clock of the test. Its ID is the lowest,
/// because the others have one from here already.
async fn late(cx: &Cx, clock: &podnest_core::TestClock) {
    let time = ulid::Ulid::from_parts(podnest_core::Clock::now_ms(clock) as u64, 1);
    let time = time.to_string().to_lowercase();
    let tx = cx.db.begin_write().await.unwrap();
    let row = backups::Entity::find().order_by_asc(backups::Column::Id).one(&*tx).await;
    let row = row.unwrap().unwrap();
    let all = jobs::Entity::find().all(&*tx).await.unwrap();
    let job = all.into_iter().find(|job| job.payload.0["backup_id"] == *row.id).unwrap();
    backups::Entity::delete_by_id(&row.id).exec(&*tx).await.unwrap();
    jobs::Entity::delete_by_id(&job.id).exec(&*tx).await.unwrap();
    let (mut row, mut job) =
        (row.into_active_model().reset_all(), job.into_active_model().reset_all());
    row.id = Set(format!("bak_{time}"));
    job.id = Set(format!("job_{time}x"));
    job.payload =
        Set(Json(json!({ "handler": "backups.make", "backup_id": format!("bak_{time}") })));
    row.insert(&*tx).await.unwrap();
    job.insert(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_failed_backup_of_a_database_says_where_it_is() {
    both(|db| async move {
        let install = Install::at(db, Some("podnest.test".into())).await;
        let cx = install.cx();
        hears(&install).await;
        install.project("Shop").await;
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        // Nothing runs here, so its backup fails.
        let new = NewDatabase {
            environment_id: environment.id,
            server_id: LOCAL_SERVER.into(),
            name: new_id("shop").replace('_', "-"),
            engine: "postgres".into(),
            ..Default::default()
        };
        let new = CreateDatabase::new(new).unwrap();
        let id = done(cx, &install.team.owner, new).await.id;
        let store = install.store.clone();
        let plan = CreatePlan::new(id.clone(), store, "0 3 * * *".into(), None, None, None);
        done(cx, &install.team.owner, plan).await;
        install.team.clock.advance(Duration::from_secs(24 * 60 * 60));
        let backups = Backups::new(&install.engine);
        backups.start_due().await.unwrap();
        let row = backups::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        backups.make(&row.id, &CancellationToken::new()).await.unwrap_err();

        let told = notices(cx).await.pop().unwrap();
        assert_eq!(told["event"], "backup.failed");
        assert_eq!(told["url"], format!("https://podnest.test/databases/{id}/backups"));
        let place = json!([
            { "name": "Project", "value": "Shop" },
            { "name": "Environment", "value": "production" },
        ]);
        assert_eq!(told["facts"], place);
    })
    .await;
}

/// The job that makes an older version live again came late.
#[test]
fn a_version_that_a_person_let_go_live_meanwhile_stays() {
    run(async {
        let world = World::new().await;
        let app = world.app(&new_id("app").replace('_', "-")).await;
        app.push_text("older");
        app.deploy().await;
        let older = app.live().await.unwrap();
        app.push_text("newer");
        app.deploy().await;
        let job = NewJob {
            kind: JobKind::Restore,
            payload: serde_json::json!({ "handler": "backups.deploy_again", "go_live": [older] }),
            server_id: LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: 0,
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        queue::enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "newer".into()));
    });
}

/// The whole promise, with a real app and a real database.
#[test]
fn apps_and_databases_come_back_on_a_new_server() {
    run(async {
        let mut world = World::new().await;
        world.cx.secrets = Arc::new(SecretBox::load_or_create(&world.config.key_file()).unwrap());
        world.restart_engine();
        let folder = tempfile::tempdir().unwrap();
        let places = folder.path().join("places");
        let store = add_store(&world.cx, &world.team, &places).await;
        plan_outside(&world.cx, &world.team).await;

        let app_id = {
            let app = world.app(&new_id("app").replace('_', "-")).await;
            world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
            app.push_text("still here");
            app.deploy().await;
            assert_eq!(app.visit("/").await, (200, "still here".into()));
            // A newer version was not good, so a person went back.
            let good = app.live().await.unwrap();
            app.push_text("broken");
            app.deploy().await;
            world.act(Rollback { deploy_id: good }).await;
            world.finish().await;
            assert_eq!(app.visit("/").await, (200, "still here".into()));
            let live = app.live().await.unwrap();
            docker(&["exec", &live, "sh", "-c", "echo cat > /srv/uploads/picture"]);
            app.id.clone()
        };
        let damaged_id = {
            let app = world.app(&new_id("damaged").replace('_', "-")).await;
            world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
            app.push_text("damaged");
            app.deploy().await;
            app.id.clone()
        };
        let project = async |name: &str| {
            let name = new_id(name).replace('_', "-");
            let new = CreateCompose::new(&world.environment, name, Stack::new(SITE));
            let id = world.act(new).await.id;
            world.remember_images(&id);
            world.act(CreateDeploy::new(&id, None)).await;
            world.finish().await;
            assert_eq!(runs(&format!("{id}-web")), Some(true));
            id
        };
        let (site, stopped) = (project("site").await, project("stopped").await);
        for id in [&site, &stopped] {
            let page = format!("echo {id} > /www/index.html");
            docker(&["exec", &format!("{id}-web"), "sh", "-c", &page]);
        }
        world.act(StopCompose { id: stopped.clone() }).await;
        world.finish().await;
        let name = new_id("shop").replace('_', "-");
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: name.clone(),
            engine: "postgres".into(),
            version: Some("17-alpine".into()),
            password: Some(Secret::from(PASSWORD)),
            ..Default::default()
        };
        let service = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;
        let sql = |name: &str, sql: &str| {
            let command = r#"psql -XqAtU "$POSTGRES_USER" -d "$POSTGRES_DB" -c "$1""#;
            docker(&["exec", name, "sh", "-c", command, "psql", sql])
        };
        sql(&name, "CREATE TABLE t (v text); INSERT INTO t VALUES ('first')");
        world.act(CreateBackup::new(&service, &store)).await;
        world.finish().await;
        for id in [&app_id, &damaged_id, &site, &stopped] {
            world.act(CreateBackup::new(id, &store).offline(true)).await;
            world.finish().await;
        }
        // A file that somebody sent is no data of the database, also if it is the newest.
        let sent = backups::Entity::find().filter(backups::Column::ServiceId.eq(&service));
        let sent = sent.one(world.cx.db.read()).await.unwrap().unwrap();
        let sent = backups::ActiveModel {
            id: Set("bak_zzzzzzzzzzzzzzzzzzzzzzzzzz".into()),
            location: Set(Some("sent.files/x.backup".into())),
            reason: Set(BackupReason::Upload),
            ..sent.into()
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        backups::Entity::insert(sent).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.act(CreateBackup::new(PODNEST, &store)).await;
        world.finish().await;
        // Podnest's own copy does not know this one yet.
        sql(&name, "UPDATE t SET v = 'newest'");
        world.act(CreateBackup::new(&service, &store)).await;
        world.finish().await;
        let made = backups::Entity::find().all(world.cx.db.read()).await.unwrap();
        assert!(made.iter().all(|row| row.state == BackupState::Done), "{made:?}");
        let made_of = |service: &String| {
            let row = made.iter().find(|row| row.service_id.as_ref() == Some(service)).unwrap();
            places.join(row.location.as_ref().unwrap())
        };
        let file = recovery_file(&world.config, &world.cx).await.unwrap();
        // One that is newer and opens, but is no copy of Podnest.
        world.act(CreateBackup::new(&service, &store)).await;
        world.finish().await;
        let newest = backups::Entity::find()
            .filter(backups::Column::Reason.ne(BackupReason::Upload))
            .order_by_desc(backups::Column::Id);
        let newest = newest.one(world.cx.db.read()).await.unwrap().unwrap().location.unwrap();
        let wrong = places.join("podnest.install").join(newest.split_once('/').unwrap().1);
        fs::rename(places.join(&newest), wrong).unwrap();

        // The server is gone, with its containers, volumes and images.
        let label = format!("label=dev.podnest.environment={}", world.environment);
        for id in docker(&["ps", "-aq", "--filter", &label]).lines() {
            docker(&["rm", "-fv", id]);
        }
        for id in docker(&["volume", "ls", "-q", "--filter", &label]).lines() {
            docker(&["volume", "rm", id]);
        }
        for service in [&app_id, &damaged_id, &site, &stopped] {
            let images = format!("podnest-app/{service}");
            for name in docker(&["images", "--format", "{{.Repository}}:{{.Tag}}", &images]).lines()
            {
                docker(&["rmi", "-f", name]);
            }
        }
        assert_eq!(runs(&name), None);

        let new = new_install(&folder.path().join("new"));
        let text = restore_server(&new, &lead_to(&file, &places)).await.unwrap();
        assert!(
            text.contains(
                "it restores 1 databases and the files of 4 apps and projects, and then deploys 3 apps"
            ),
            "{text}"
        );
        assert!(text.contains("1 newer backups could not be opened"), "{text}");
        // This one cannot be read to its end.
        let half = made_of(&damaged_id);
        let bytes = fs::read(&half).unwrap();
        fs::write(&half, &bytes[..bytes.len() / 2]).unwrap();
        world.config.data_dir = new.data_dir.clone();
        world.cx.db = Db::connect(&new.database_url).await.unwrap();
        world.cx.secrets = Arc::new(SecretBox::load_or_create(&new.key_file()).unwrap());
        world.restart_engine();
        loop {
            world.finish().await;
            let open = jobs::Entity::find()
                .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
                .all(world.cx.db.read())
                .await
                .unwrap();
            if open.is_empty() {
                break;
            }
            world.team.clock.advance(std::time::Duration::from_secs(5));
        }
        // Podnest itself is backed up after a restore, but its place outside is only a name here.
        let failed: Vec<_> = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Failed))
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .all(world.cx.db.read())
            .await
            .unwrap();
        // Only the damaged one is not there, and it does not start with an empty volume.
        assert_eq!(failed.len(), 2, "{failed:?}");
        let told = failed.iter().filter_map(|job| job.error.as_deref()).collect::<String>();
        assert!(told.contains("its files could not be restored, so it stays stopped"), "{told}");
        let versions = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(&damaged_id));
        assert_eq!(versions.all(world.cx.db.read()).await.unwrap().len(), 1);
        assert_eq!(sql(&name, "SELECT v FROM t"), "newest");
        let app = services::Entity::find_by_id(&app_id).one(world.cx.db.read()).await.unwrap();
        let app = app.unwrap();
        let answer = world.visit(&format!("{}.apps.test", app.slug), "/").await.unwrap();
        assert_eq!(answer, (200, "still here".into()));
        let live = app.live_deploy_id.as_ref().unwrap();
        assert_eq!(docker(&["exec", live, "cat", "/srv/uploads/picture"]), "cat");
        assert!(app.auto_deploy_paused_at.is_some(), "the next push must still wait");
        assert_eq!(runs(&format!("{site}-web")), Some(true));
        let page = docker(&["exec", &format!("{site}-web"), "cat", "/www/index.html"]);
        assert_eq!(page, site);
        assert_eq!(runs(&format!("{stopped}-web")), None);
        world.act(StartCompose { id: stopped.clone() }).await;
        world.finish().await;
        let page = docker(&["exec", &format!("{stopped}-web"), "cat", "/www/index.html"]);
        assert_eq!(page, stopped);
    });
}

/// A wrong place must not show only when the first backup at night fails.
#[tokio::test]
async fn a_place_is_tried_before_a_backup_needs_it() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (backups, store) = (Backups::new(&install.engine), &install.store);
        backups.check_store(store).await.unwrap();
        let left: Vec<_> = fs::read_dir(install.places.join("podnest.check"))
            .map(|files| files.flatten().collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
        fs::remove_dir_all(&install.places).unwrap();
        assert!(backups.check_store(store).await.is_err());

        // After a backup that failed, Podnest tries the place by itself.
        let problems = async || {
            let db = install.cx().db.read();
            let row = backup_stores::Entity::find_by_id(store).one(db).await.unwrap().unwrap();
            store_problems(db, &[row]).await.unwrap()
        };
        assert!(problems().await.is_empty());
        let new = CreateBackup::new(PODNEST, store);
        let id = done(install.cx(), &install.team.owner, new).await.id;
        assert!(backups.make(&id, &CancellationToken::new()).await.is_err());
        let check = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Check));
        let check = check.one(install.cx().db.read()).await.unwrap().unwrap();
        let mut check = check.into_active_model();
        check.state = Set(JobState::Failed);
        let error = backups.check_store(store).await.unwrap_err();
        check.error = Set(Some(error.public_message()));
        let tx = install.cx().db.begin_write().await.unwrap();
        check.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(problems().await[store].contains("does not see the folder"));
    })
    .await;
}
