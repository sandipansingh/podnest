//! The volumes of apps and Compose projects, backed up and restored. They need Docker.

#[path = "backups/versity.rs"]
mod versity;
mod world;

use std::path::{Path, PathBuf};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::{
            CreateBackup, CreateStore, Fields, PODNEST, RestoreData, StopBackup, VerifyBackup,
        },
        compose::{ChangeCompose, CreateCompose, Stack, StartCompose, StopCompose},
        deploys::{CreateDeploy, StartApp, StopApp, Waking, wake},
        volumes::CreateVolume,
    },
};
use podnest_core::{Secret, SecretBox};
use podnest_db::{
    entities::{backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState, StoreKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
    testing::both,
};
use podnest_engine::{backups::Backups, compose, repair::repair};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{Duration, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use world::{World, docker, run, runs};

/// A real database, and a program that writes files.
const SHOP: &str = r#"
services:
  web:
    image: busybox:1.37
    init: true
    command: httpd -f -h /files
    expose: [80]
    volumes: [ "files:/files" ]
  db:
    image: postgres:17-alpine
    environment: { POSTGRES_PASSWORD: secret }
    volumes: [ "data:/var/lib/postgresql/data" ]
    healthcheck: { test: pg_isready -h 127.0.0.1 -U postgres, interval: 1s, retries: 60 }
volumes: { data: {}, files: {} }
"#;

/// A place for backups that never takes a file.
async fn slow_place(world: &World) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/backups", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((mut connection, _)) = listener.accept().await {
            let mut start = vec![0; 1024];
            let read = connection.read(&mut start).await.unwrap();
            let start = String::from_utf8_lossy(&start[..read]).into_owned();
            let mut words = start.split(' ');
            let (method, path) = (words.next().unwrap(), words.next().unwrap());
            if method != "PUT" {
                // Every folder is there.
                let text = format!(
                    r#"<multistatus xmlns="DAV:"><response><href>{path}</href><propstat><prop>
                    <resourcetype><collection/></resourcetype></prop></propstat></response>
                    </multistatus>"#
                );
                let head = "HTTP/1.1 207 Multi-Status\r\nconnection: close";
                let answer = format!("{head}\r\ncontent-length: {}\r\n\r\n{text}", text.len());
                connection.write_all(answer.as_bytes()).await.unwrap();
            }
            open.push(connection);
        }
    });
    let settings = [("url", &*url), ("username", "me"), ("password", "secret")];
    let settings = settings.map(|(name, value)| (name.into(), Some(Secret::from(value))));
    let team = world.team.id.clone();
    let new = CreateStore::new(team, StoreKind::Webdav, "slow".into(), settings.into());
    world.act(new).await.id
}

struct Shop<'a> {
    world: &'a World,
    id: String,
    store: String,
    places: tempfile::TempDir,
}

impl<'a> Shop<'a> {
    async fn new(world: &'a World) -> Self {
        let mut stack = Stack::new(SHOP);
        stack.web = Vec::new();
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let new = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(new).await.id;
        let id = world.act(CreateCompose::new(&world.environment, "shop", stack)).await.id;
        let shop = Self { world, id, store, places };
        shop.deploy().await;
        shop
    }

    async fn deploy(&self) {
        self.world.remember_images(&self.id);
        let id = self.world.act(CreateDeploy::new(&self.id, None)).await.id;
        self.world.finish().await;
        let deploy = self.world.deploy(&id).await;
        assert_eq!(deploy.reason, None);
    }

    fn sh(&self, name: &str, script: &str) -> String {
        docker(&["exec", &format!("{}-{name}", self.id), "sh", "-c", script])
    }

    fn write(&self, text: &str) {
        self.sh("web", &format!("echo {text} > /files/page"));
        self.ready();
        let sql = "psql -U postgres -c";
        self.sh("db", &format!("{sql} 'CREATE TABLE IF NOT EXISTS t (v text)'"));
        self.sh(
            "db",
            &format!(
                "{sql} \"DELETE FROM t\" {sql_c} \"INSERT INTO t VALUES ('{text}')\"",
                sql_c = "-c"
            ),
        );
    }

    fn ready(&self) {
        self.sh("db", "until pg_isready -h 127.0.0.1 -U postgres; do sleep 0.2; done");
    }

    fn holds(&self, text: &str) {
        self.ready();
        assert_eq!(self.sh("web", "cat /files/page"), text);
        assert_eq!(self.sh("db", "psql -U postgres -Atc 'SELECT v FROM t'"), text);
    }

    async fn rows(&self) -> Vec<backups::Model> {
        let rows = backups::Entity::find().order_by_asc(backups::Column::Id);
        rows.all(self.world.cx.db.read()).await.unwrap()
    }

    async fn backup(&self) -> backups::Model {
        self.world.act(CreateBackup::new(&self.id, &self.store).offline(true)).await;
        self.world.finish().await;
        self.rows().await.pop().unwrap()
    }

    /// Returns what is wrong with a backup.
    async fn check(&self, id: &str) -> Option<String> {
        self.world.act(VerifyBackup { id: id.to_owned() }).await;
        self.world.finish().await;
        assert_eq!(runs(&format!("check-{id}")), None);
        let row = backups::Entity::find_by_id(id).one(self.world.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        assert!(row.verified_at.is_some(), "the check could not be done");
        row.verify_result
    }

    /// Lets no job of this kind run.
    async fn forget_jobs(&self, kind: JobKind) {
        let tx = self.world.cx.db.begin_write().await.unwrap();
        let jobs = jobs::Entity::delete_many().filter(jobs::Column::Kind.eq(kind));
        jobs.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Returns why it failed.
    async fn restore(&self, id: &str) -> Option<String> {
        self.world.act(RestoreData::new(id, false)).await;
        self.world.finish().await;
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .order_by_desc(jobs::Column::Id);
        let job = jobs.one(self.world.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.state == JobState::Failed, job.error.is_some());
        job.error
    }
}

#[test]
fn a_project_gets_its_files_and_its_database_back() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = Shop::new(&world).await;
        shop.write("first");
        // Everything that is easily lost on the way.
        shop.sh(
            "web",
            "cd /files; mkdir -p 'a folder/deep'; echo x > 'a folder/deep/ü'; \
             chown 999:33 'a folder/deep/ü'; chmod 4640 'a folder/deep/ü'; touch -d '2020-01-02' old; \
             ln -s ../nowhere link; ln page same; mkdir closed; chmod 700 closed; chown 5:6 closed; \
             ln -sf /files/socket /dev/log; syslogd; \
             sleep 1; test -S socket",
        );
        let list = "cd /files; find . ! -type s | sort | tr '\\n' '\\0' | xargs -0 \
                    stat -c '%n %u:%g %a %h %N'; \
                    stat -c %Y old";
        let before = shop.sh("web", list);
        assert!(before.contains("ü 999:33 4640 1"), "{before}");

        let made = shop.backup().await;
        assert_eq!(made.state, BackupState::Done);
        assert!(made.location.as_ref().unwrap().starts_with("shop/"));
        let file = std::fs::read(shop.places.path().join(made.location.as_ref().unwrap())).unwrap();
        assert!(!file.windows(9).any(|part| part == b"PG_VERSIO"), "it is not encrypted");
        // It runs again by itself.
        shop.holds("first");
        assert_eq!(runs(&format!("backup-{}", shop.id)), None);

        // A check reads all of it, and never touches the project.
        assert_eq!(shop.check(&made.id).await, None);
        shop.holds("first");

        // A volume that is newer than the backup is left alone.
        let mut change = ChangeCompose::new(&shop.id);
        let more = SHOP
            .replace("\"files:/files\"", "\"files:/files\", \"newer:/newer\"")
            .replace("files: {}", "files: {}, newer: {}");
        change.compose = Some(more.into());
        world.act(change).await;
        shop.deploy().await;
        shop.write("second");
        shop.sh(
            "web",
            "echo kept > /newer/x; echo gone > /files/later; rm '/files/a folder/deep/ü'",
        );

        assert_eq!(shop.restore(&made.id).await, None);
        shop.holds("first");
        assert_eq!(shop.sh("web", list), before);
        assert_eq!(shop.sh("web", "cat /newer/x"), "kept");

        // The data from right before can come back too.
        let copy = shop.rows().await.pop().unwrap();
        assert_eq!((copy.reason, copy.state), (BackupReason::BeforeRestore, BackupState::Done));
        assert_eq!(shop.restore(&copy.id).await, None);
        shop.holds("second");
        assert_eq!(shop.sh("web", "cat /files/later"), "gone");
    }));
}

#[test]
fn a_project_never_stays_down_because_of_a_backup() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.write("first");
        let good = shop.backup().await;
        shop.write("second");

        // A file that opens, but holds something else.
        world.act(CreateBackup::new(PODNEST, &shop.store)).await;
        world.finish().await;
        let other = shop.rows().await.pop().unwrap();
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut row = other.clone().into_active_model();
        row.service_id = Set(Some(shop.id.clone()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let wrong = "This backup does not hold the files of volumes.";
        assert_eq!(shop.check(&other.id).await.as_deref(), Some(wrong));
        let error = shop.restore(&other.id).await.unwrap();
        assert!(error.contains(wrong), "{error}");
        shop.holds("second");

        // The place for backups is away.
        let away = shop.places.path().with_extension("away");
        std::fs::rename(shop.places.path(), &away).unwrap();
        assert_eq!(shop.backup().await.state, BackupState::Failed);
        shop.holds("second");
        let error = shop.restore(&good.id).await.unwrap();
        assert!(error.contains("nothing was changed"), "{error}");
        shop.holds("second");
        std::fs::rename(&away, shop.places.path()).unwrap();

        // Nobody knows how long a place for backups takes.
        let slow = slow_place(&world).await;
        world.act(CreateBackup::new(&shop.id, &slow).offline(true)).await;
        shop.forget_jobs(JobKind::Backup).await;
        let late = shop.rows().await.pop().unwrap();
        let backups =
            Backups::new(&world.engine).nothing_aside().resting_at_most(Duration::from_secs(3));
        let stop = CancellationToken::new();
        let error = backups.make(&late.id, &stop).await.unwrap_err().public_message();
        assert!(error.contains("too slow"), "{error}");
        assert_eq!(shop.rows().await.pop().unwrap().state, BackupState::Failed);
        world.finish().await;
        shop.holds("second");

        // Neither the backup nor the data from before can be put back, so its files may be half.
        let bad = Some(&*other.id);
        let backups = Backups::new(&world.engine);
        let error = backups.restore(&other.id, bad, None, true, &stop).await.unwrap_err();
        let error = error.public_message();
        assert!(error.contains("It stays stopped"), "{error}");
        world.finish().await;
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(runs(&format!("{}-web", shop.id)), None);
        world.act(StartCompose { id: shop.id.clone() }).await;
        world.finish().await;
        shop.holds("second");

        // engine was killed in the middle, so its helper is still there and the project is down.
        let web = format!("{}-web", shop.id);
        let helper = format!("backup-{}", shop.id);
        docker(&["rm", "-f", &web]);
        let label = |name: &str, value: &str| format!("--label=dev.podnest.{name}={value}");
        let environment = label("environment", &world.environment);
        let of = [label("managed", "true"), label("service", &shop.id), label("compose", "backup")];
        let [managed, service, compose] = &of;
        docker(&[
            "run",
            "-d",
            "--name",
            &helper,
            managed,
            service,
            compose,
            &environment,
            "busybox:1.37",
            "sleep",
            "99",
        ]);
        compose::repair(&world.engine).await.unwrap();
        shop.holds("second");
        assert_eq!(runs(&helper), None);

        // One that a person stopped is backed up and restored too, and stays stopped.
        world.act(StopCompose { id: shop.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.backup().await.state, BackupState::Done);
        assert_eq!(shop.restore(&good.id).await, None);
        compose::repair(&world.engine).await.unwrap();
        assert_eq!((runs(&web), runs(&helper)), (None, None));
    });
}

#[test]
fn an_app_runs_again_soon_after_its_backup_was_stopped() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("photos").await;
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        // More than a connection takes by itself, so that Docker waits for the place too.
        inside(&one, "dd if=/dev/urandom of=large bs=1M count=30");

        let slow = slow_place(&world).await;
        world.act(CreateBackup::new(&app.id, &slow).offline(true)).await;
        let newest = async || {
            let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
            rows.one(world.cx.db.read()).await.unwrap().unwrap()
        };
        world.work.look().await.unwrap();
        let helper = format!("backup-{}", app.id);
        while runs(&helper).is_none() {
            sleep(Duration::from_millis(100)).await;
        }
        assert_ne!(runs(&one), Some(true), "it is offline for the backup");

        world.act(StopBackup { id: newest().await.id }).await;
        let back = async {
            while runs(&one) != Some(true) {
                world.work.look().await.unwrap();
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(25), back).await.expect("it runs again");
        assert_eq!(runs(&helper), None);
        assert_eq!(newest().await.state, BackupState::Failed);

        // One that takes too long lets go of the files as fast.
        world.act(CreateBackup::new(&app.id, &slow).offline(true)).await;
        let late = newest().await.id;
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let backups =
            Backups::new(&world.engine).nothing_aside().resting_at_most(Duration::from_secs(3));
        let stop = CancellationToken::new();
        // The app gets 10 seconds to stop and the copy 3. A slow machine needs some for the rest.
        let making = timeout(Duration::from_secs(30), backups.make(&late, &stop));
        let error = making.await.expect("it ends soon").unwrap_err().public_message();
        assert!(error.contains("too slow"), "{error}");
        while runs(&one) != Some(true) {
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(200)).await;
        }

        // With room on this server, the app waits only for its disk, and the place gets the rest later.
        let before = docker(&["inspect", "-f", "{{.State.StartedAt}}", &one]);
        let stop = CancellationToken::new();
        world.act(CreateBackup::new(&app.id, &slow).offline(true)).await;
        let waits = newest().await.id;
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        // However full the disk of this machine is.
        let backups = Backups::new(&world.engine).aside_below(101);
        let back = async {
            // It gets a new container, so for a moment there is none.
            while runs(&one) != Some(true)
                || docker(&["inspect", "-f", "{{.State.StartedAt}}", &one]) == before
            {
                world.work.look().await.unwrap();
                sleep(Duration::from_millis(200)).await;
            }
            let state = newest().await.state;
            stop.cancel();
            state
        };
        let both = async { tokio::join!(backups.make(&waits, &stop), back) };
        let (made, state) = timeout(Duration::from_secs(60), both).await.expect("it runs again");
        assert_eq!(state, BackupState::Running);
        assert!(made.is_err(), "the place never took it");
        assert_eq!((runs(&one), runs(&helper)), (Some(true), None));
    }));
}

/// The file in the folder that stays.
fn inside(deploy: &str, script: &str) -> String {
    docker(&["exec", deploy, "sh", "-c", &format!("cd /srv/uploads; {script}")])
}

#[test]
fn an_app_gets_its_files_back_and_nothing_starts_it_meanwhile() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let store = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(store).await.id;
        let newest = async |world: &World| {
            let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
            rows.one(world.cx.db.read()).await.unwrap().unwrap()
        };

        let app = world.app("photos").await;
        let id = app.id.clone();
        world.act(CreateVolume::new(&id, "Uploads", "/srv/uploads")).await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        inside(&one, "echo cat > picture");
        // A container that was left behind, whose deploy is no longer known, is stopped like others.
        let label = format!("dev.podnest.service={id}");
        let gone = "dev.podnest.deploy=dep_gone";
        let labels = ["--label", &label, "--label", gone, "--label", "dev.podnest.managed=true"];
        let left = [&["run", "-d", "--rm"], &labels[..], &["busybox:1.37", "sleep", "600"]];
        let left = docker(&left.concat()).trim().to_owned();
        world.act(CreateBackup::new(&id, &store).offline(true)).await;
        world.finish().await;
        let made = newest(&world).await;
        assert_eq!(made.state, BackupState::Done);
        assert_eq!(runs(&left), None);
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        inside(&one, "echo dog > picture; echo x > later");
        world.act(RestoreData::new(&made.id, false)).await;
        world.finish().await;
        assert_eq!(inside(&one, "ls; cat picture"), "picture\ncat");
        assert_eq!(app.visit("/").await, (200, "version one".into()));
        world.act(VerifyBackup { id: made.id.clone() }).await;
        world.finish().await;
        let row = backups::Entity::find_by_id(&made.id).one(world.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        assert_eq!((row.verified_at.is_some(), row.verify_result), (true, None));

        // While its files are copied, neither repair nor a deploy starts it. The deploy waits longer
        // than an app may take to answer, and goes on afterwards.
        let copying = compose::lock(&id).await;
        docker(&["stop", "-t", "0", &one]);
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&one), Some(false));
        app.push_text("version two");
        app.set("health_timeout_seconds", json!(2)).await;
        let two = app.queue().await;
        let wait = async {
            sleep(Duration::from_secs(20)).await;
            assert_eq!((runs(&one), runs(&two)), (Some(false), None));
            drop(copying);
        };
        tokio::join!(world.finish(), wait);
        assert_eq!(world.deploy(&two).await.reason, None);
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        // A visitor of an old version cannot start it meanwhile, and holds up nothing.
        docker(&["stop", "-t", "0", &one]);
        let service = world.service(&id).await;
        let copying = compose::lock(&id).await;
        assert_eq!(wake(&world.cx, &service, &one).await.unwrap(), Waking::Soon);
        timeout(Duration::from_secs(30), world.finish()).await.expect("it waits for the copy");
        assert_eq!(runs(&one), Some(false));
        drop(copying);
        // The same job tries again after 5 seconds.
        world.team.clock.advance(Duration::from_secs(5));
        assert_eq!(wake(&world.cx, &service, &one).await.unwrap(), Waking::Soon);
        world.finish().await;
        assert_eq!(runs(&one), Some(true));
        docker(&["stop", "-t", "0", &one]);

        // engine ends in the middle of a copy. The next one starts the app.
        docker(&["stop", "-t", "0", &two]);
        world.restart_engine();
        // Another check looks at the app at the same moment.
        let looking = compose::lock(&id).await;
        let look = async {
            sleep(Duration::from_millis(500)).await;
            drop(looking);
        };
        let (repaired, ()) = tokio::join!(repair(&world.engine), look);
        repaired.unwrap();
        assert_eq!(runs(&two), Some(true));
        assert_eq!(inside(&two, "cat picture"), "cat");

        // engine ends in the middle of a restore, so the files may be half. Nothing starts the app
        // before the restore has gone on.
        inside(&two, "echo dog > picture");
        world.act(RestoreData::new(&made.id, false)).await;
        docker(&["stop", "-t", "0", &two]);
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .col_expr(jobs::Column::Tries, Expr::value(1))
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&two), Some(false));
        world.finish().await;
        assert_eq!(inside(&two, "cat picture"), "cat");

        // engine crashed twice in a restore, so nobody goes on with it. The files may be half.
        world.act(RestoreData::new(&made.id, false)).await;
        docker(&["stop", "-t", "0", &two]);
        let given_up = "It was interrupted twice, so it was stopped.";
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .col_expr(jobs::Column::State, Expr::value(JobState::Failed))
            .col_expr(jobs::Column::Error, Expr::value(given_up))
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&two), Some(false));
        Backups::new(&world.engine).tidy().await.unwrap();
        world.finish().await;
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&two), Some(false));
        let job = jobs::Entity::find().filter(jobs::Column::Error.starts_with(given_up));
        let error = job.one(world.cx.db.read()).await.unwrap().unwrap().error.unwrap();
        assert!(error.contains("restore that one. It stays stopped"), "{error}");
        world.act(StartApp { id: id.clone() }).await;
        world.finish().await;
        assert_eq!(runs(&two), Some(true));

        // One that a person stopped stays so.
        world.act(StopApp { id: id.clone() }).await;
        world.finish().await;
        world.act(CreateBackup::new(&id, &store).offline(true)).await;
        world.finish().await;
        assert_eq!(newest(&world).await.state, BackupState::Done);
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&two), Some(false));
    }));
}

#[test]
fn an_app_keeps_running_if_its_files_do_not_fit() {
    run(async {
        let world = World::new().await;
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let store = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(store).await.id;
        let app = world.app("photos").await;
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        let started = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &one]);
        let newest = async || {
            let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
            rows.one(world.cx.db.read()).await.unwrap().unwrap()
        };
        let why = async || {
            let jobs = jobs::Entity::find().filter(jobs::Column::Error.is_not_null());
            let job = jobs.order_by_desc(jobs::Column::Id).one(world.cx.db.read()).await;
            job.unwrap().unwrap().error.unwrap()
        };

        // It is all hole, so it takes nothing here. In a backup it would be as long as it says.
        inside(&one, "echo cat > picture; truncate -s 15000G holes");
        let before = started();
        world.act(CreateBackup::new(&app.id, &store).offline(true)).await;
        world.finish().await;
        assert_eq!(newest().await.state, BackupState::Failed);
        let error = why().await;
        assert!(error.contains("The place for backups has no room for these files"), "{error}");
        assert_eq!(started(), before, "it was never stopped");

        inside(&one, "rm holes");
        // A place that is away is noticed before the app stops too.
        let team = world.team.id.clone();
        let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let settings = [
            ("url", format!("http://{nobody}/backups")),
            ("username", "me".into()),
            ("password", "secret".into()),
        ];
        let settings = settings.map(|(name, value)| (name.into(), Some(Secret::from(value))));
        let away = CreateStore::new(team, StoreKind::Webdav, "away".into(), settings.into());
        let away = world.act(away).await.id;
        world.act(CreateBackup::new(&app.id, &away).offline(true)).await;
        world.finish().await;
        assert_eq!(newest().await.state, BackupState::Failed);
        assert_eq!(started(), before, "it was never stopped");

        world.act(CreateBackup::new(&app.id, &store).offline(true)).await;
        world.finish().await;
        let made = newest().await;
        assert_eq!(made.state, BackupState::Done);
        inside(&one, "echo dog > picture");

        // A place that takes long to finish a file keeps the app offline only until it is read.
        let slow = slow_place(&world).await;
        world.act(CreateBackup::new(&app.id, &slow).offline(true)).await;
        let forget_jobs = async || {
            let tx = world.cx.db.begin_write().await.unwrap();
            jobs::Entity::delete_many().exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        forget_jobs().await;
        let (late, stop) = (newest().await.id, CancellationToken::new());
        let backups = Backups::new(&world.engine).busy_at_most(Duration::from_secs(20));
        let before = started();
        let runs_again = async {
            while started() == before {
                sleep(Duration::from_secs(1)).await;
                world.finish().await;
            }
            (runs(&one), started(), newest().await.state)
        };
        let making = async {
            let made = backups.make(&late, &stop).await;
            made.unwrap_err().public_message()
        };
        let (error, (up, after, state)) = tokio::join!(making, runs_again);
        assert!(error.contains("took more than"), "{error}");
        assert_eq!((up, state), (Some(true), BackupState::Running));
        assert_ne!(after, before, "it was stopped while its files were read");
        assert_eq!(newest().await.state, BackupState::Failed);
        // The check of this place would wait for it too.
        forget_jobs().await;

        let size = async |bytes: i64| {
            let tx = world.cx.db.begin_write().await.unwrap();
            let mut row = made.clone().into_active_model();
            row.size_bytes = Set(Some(bytes));
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        size(1 << 50).await;
        let before = started();
        world.act(RestoreData::new(&made.id, false)).await;
        world.finish().await;
        let error = why().await;
        assert!(error.contains("The server has no room for these files"), "{error}");
        assert!(error.contains("nothing was changed"), "{error}");
        assert_eq!((started(), inside(&one, "cat picture")), (before, "dog".into()));

        size(made.size_bytes.unwrap()).await;
        world.act(RestoreData::new(&made.id, false)).await;
        world.finish().await;
        assert_eq!(inside(&one, "cat picture"), "cat");
    });
}

#[test]
fn a_volume_that_a_restore_leaves_alone_makes_no_room() {
    run(async {
        let world = World::new().await;
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let store = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(store).await.id;
        let app = world.app("photos").await;
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        inside(&one, "echo cat > picture");
        world.act(CreateBackup::new(&app.id, &store).offline(true)).await;
        world.finish().await;
        let made = backups::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();

        world.act(CreateVolume::new(&app.id, "Films", "/srv/films")).await;
        app.push_text("version two");
        let two = app.deploy().await.id;
        inside(&two, "echo dog > picture; fallocate -l 3000000000 /srv/films/film");
        // 1.5 GB more than can be used, and the 3 GB of the film stay. Other tests use the disk too.
        let free = world.engine.host(LOCAL_SERVER).await.unwrap().disk().await.unwrap().free_bytes;
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut row = made.clone().into_active_model();
        row.size_bytes = Set(Some(free as i64 - (2 << 30) + 1_500_000_000));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.act(RestoreData::new(&made.id, false)).await;
        world.finish().await;
        let job = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Restore));
        let error = job.one(world.cx.db.read()).await.unwrap().unwrap().error;
        let error = error.expect("it began although it does not fit");
        assert!(error.contains("The server has no room for these files"), "{error}");
        assert_eq!(inside(&two, "cat picture"), "dog");
    });
}

/// An app with a volume, and a folder for its backups.
async fn photos(world: &World, places: &Path) -> (String, String, String) {
    let folder = Secret::from(places.to_str().unwrap());
    let settings = Fields::from([("folder".into(), Some(folder))]);
    let team = world.team.id.clone();
    let store = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
    let store = world.act(store).await.id;
    let app = world.app("photos").await;
    world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
    app.push_text("version one");
    let deploy = app.deploy().await.id;
    (app.id, store, deploy)
}

async fn back_up(world: &World, app: &str, store: &str) -> backups::Model {
    world.act(CreateBackup::new(app, store).offline(true)).await;
    world.finish().await;
    let rows = backups::Entity::find().order_by_desc(backups::Column::Id);
    let made = rows.one(world.cx.db.read()).await.unwrap().unwrap();
    assert_eq!(made.state, BackupState::Done, "{}", world.trouble().await);
    made
}

async fn bring_back(world: &World, id: &str) {
    world.act(RestoreData::new(id, false)).await;
    world.finish().await;
    let job = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Restore));
    let job = job.order_by_desc(jobs::Column::Id).one(world.cx.db.read()).await.unwrap().unwrap();
    assert_eq!((job.error, job.state), (None, JobState::Done));
}

/// The names in the archive that a person downloads.
async fn downloaded(world: &World, id: &str) -> Vec<String> {
    let (_, mut data) = Backups::new(&world.engine).for_people(id).await.unwrap();
    let mut archive = Vec::new();
    data.read_to_end(&mut archive).await.unwrap();
    let mut archive = tar::Archive::new(&*archive);
    let names = archive.entries().unwrap().map(|entry| {
        let path = entry.unwrap().path().unwrap().into_owned();
        // Each volume is a folder with its ID.
        let inside = path.strip_prefix(".").unwrap_or(&path).components().skip(1);
        inside.collect::<PathBuf>().to_str().unwrap().to_owned()
    });
    let mut names: Vec<_> = names.filter(|name| !name.is_empty()).collect();
    names.sort();
    names
}

/// Docker's versions differ in the umask of a command, and the old backup was made with this one.
const FILES: &str = "umask 0; mkdir -p 'a folder/closed'; echo first > 'a folder/ü'; \
    yes 'a line of text' | head -n 2000 > text; head -c 3000 /dev/zero > zeros; \
    chown 999:33 'a folder/ü'; chmod 4640 'a folder/ü'; touch -d '2020-01-02' text; \
    chmod 700 'a folder/closed'; chown 5:6 'a folder/closed'; ln -s ../nowhere link; ln text same";
const LIST: &str = "find . | sort | tr '\\n' '\\0' | xargs -0 stat -c '%n %u:%g %a %h %N'; \
    stat -c %y text | cut -c 1-10; cat text zeros 'a folder/ü' | sha256sum";

/// Backups take less room since 0.1.5-preview.12. `old/files.backup` was made by the version before.
/// To make it again, run this test there with `OLD_BACKUP=<where to write it>`.
#[test]
fn a_backup_from_before_they_were_smaller_comes_back() {
    const OLD: &str = "bak_old";
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let places = tempfile::tempdir().unwrap();
        // The install that made the backup had this key.
        let key = places.path().join("key");
        std::fs::write(&key, "dGhlIGtleSBvZiBhIHRlc3QsIG5vdCBhIHNlY3JldCE=").unwrap();
        world.cx.secrets = SecretBox::load_or_create(&key).unwrap().into();
        world.restart_engine();
        let (app, store, deploy) = photos(&world, places.path()).await;
        inside(&deploy, FILES);
        let before = inside(&deploy, LIST);

        let add = async |row: backups::ActiveModel| {
            let tx = world.cx.db.begin_write().await.unwrap();
            backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        if let Ok(to) = std::env::var("OLD_BACKUP") {
            let row = backups::ActiveModel {
                id: Set(OLD.into()),
                service_id: Set(Some(app.clone())),
                store_id: Set(store.clone()),
                state: Set(BackupState::Queued),
                reason: Set(BackupReason::Manual),
                ..Default::default()
            };
            add(row).await;
            Backups::new(&world.engine).make(OLD, &CancellationToken::new()).await.unwrap();
            let row = backups::Entity::find_by_id(OLD).one(world.cx.db.read()).await.unwrap();
            let file = places.path().join(row.unwrap().location.unwrap());
            std::fs::copy(file, to).unwrap();
            return;
        }

        let new = back_up(&world, &app, &store).await;
        let file = include_bytes!("backups/old/files.backup");
        std::fs::write(places.path().join("photos/old.backup"), file).unwrap();
        let old = backups::Model {
            id: OLD.into(),
            location: Some("photos/old.backup".into()),
            size_bytes: Some(file.len() as i64),
            plain_bytes: None,
            checksum: None,
            ..new.clone()
        };
        assert!(new.size_bytes < old.size_bytes, "{:?} {:?}", new.size_bytes, old.size_bytes);
        add(old.into_active_model().reset_all()).await;

        let spoil = "rm -rf ./*; echo second > text; echo later > more";
        let names = downloaded(&world, &new.id).await;
        assert!(names.iter().any(|name| name == "a folder/ü"), "{names:?}");
        for id in [OLD, &*new.id] {
            assert_eq!(downloaded(&world, id).await, names, "{id}");
            world.act(VerifyBackup { id: id.to_owned() }).await;
            world.finish().await;
            let row = backups::Entity::find_by_id(id).one(world.cx.db.read()).await.unwrap();
            let row = row.unwrap();
            assert!(row.verified_at.is_some() && row.verify_result.is_none(), "{row:?}");

            inside(&deploy, spoil);
            bring_back(&world, id).await;
            assert_eq!(inside(&deploy, LIST), before, "{id}");
        }

        // A change near the start, where a small backup has its first line, and one later.
        let place = places.path().join(new.location.as_ref().unwrap());
        let whole = std::fs::read(&place).unwrap();
        for at in [200, whole.len() / 2] {
            let mut damaged = whole.clone();
            damaged[at] ^= 1;
            std::fs::write(&place, damaged).unwrap();
            world.act(RestoreData::new(&new.id, false)).await;
            world.finish().await;
            let job = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Restore));
            let job = job.order_by_desc(jobs::Column::Id).one(world.cx.db.read()).await;
            let error = job.unwrap().unwrap().error.expect("it is refused");
            assert!(error.contains("This backup is damaged"), "{at}: {error}");
            assert_eq!(inside(&deploy, LIST), before, "{at}");
        }
    }));
}

#[test]
fn a_backup_of_text_is_much_smaller_than_the_text() {
    run(async {
        let world = World::new().await;
        let places = tempfile::tempdir().unwrap();
        let (app, store, deploy) = photos(&world, places.path()).await;
        let list = "sha256sum *";
        inside(
            &deploy,
            "i=0; while [ $i -lt 9000 ]; do echo \"$i GET /page/$i 200\"; i=$((i+1)); done > log; \
            while [ $(stat -c %s log) -lt 50000000 ]; do cat log log log log > more; mv more log; done",
        );
        let size = async || {
            let made = back_up(&world, &app, &store).await;
            (made.size_bytes.unwrap(), made.id)
        };
        let (text, id) = size().await;
        assert!(text < 15_000_000, "50 MB of text take {text} bytes");
        let before = inside(&deploy, list);
        inside(&deploy, "echo spoiled > log");
        bring_back(&world, &id).await;
        assert_eq!(inside(&deploy, list), before);

        // What cannot become smaller does not become larger either.
        inside(&deploy, "rm log; head -c 20000000 /dev/urandom > photo");
        let before = inside(&deploy, list);
        let (photo, id) = size().await;
        assert!((20_000_000..20_100_000).contains(&photo), "{photo}");
        inside(&deploy, "rm photo");
        bring_back(&world, &id).await;
        assert_eq!(inside(&deploy, list), before);
    });
}

/// Nobody waits for ever to learn how large the files are, such as those on a network disk that hangs.
#[test]
fn a_backup_elsewhere_does_not_need_to_know_the_size() {
    run(async {
        let world = World::new().await;
        let places = tempfile::tempdir().unwrap();
        let (app, _, deploy) = photos(&world, places.path()).await;
        inside(&deploy, "yes 'a line of text' | head -c 30000000 > log; echo cat > picture");
        let before = inside(&deploy, "sha256sum *");

        let (_storage, address) = versity::Storage::start().await;
        let settings = [
            ("url", &*format!("http://{address}")),
            ("bucket", "backups"),
            ("access_key", "podnest"),
            ("secret_key", "secret-of-the-storage"),
        ];
        let settings = settings.map(|(name, value)| (name.into(), Some(Secret::from(value))));
        let team = world.team.id.clone();
        let store = CreateStore::new(team, StoreKind::S3, "elsewhere".into(), settings.into());
        let store = world.act(store).await.id;
        let small = back_up(&world, &app, &store).await;
        assert!(small.size_bytes < Some(1_000_000), "{small:?}");

        let row = backups::ActiveModel {
            id: Set("bak_hurry".into()),
            state: Set(BackupState::Queued),
            location: Set(None),
            ..small.clone().into_active_model().reset_all()
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let backups = Backups::new(&world.engine).counting_at_most(Duration::ZERO);
        backups.make("bak_hurry", &CancellationToken::new()).await.unwrap();
        world.finish().await;
        let large = backups::Entity::find_by_id("bak_hurry").one(world.cx.db.read()).await;
        let large = large.unwrap().unwrap();
        assert!(large.size_bytes > Some(30_000_000), "saved as it is");
        // So both can be compared. What differs is the first line and the encryption.
        let (plain, saved) = (small.plain_bytes.unwrap(), large.size_bytes.unwrap());
        assert!((saved - 50_000..saved).contains(&plain), "{plain} and {saved}");
        assert_eq!(large.plain_bytes, None);
        let left = docker(&["ps", "-a", "--format", "{{.Names}}"]);
        assert!(!left.contains(&app), "a helper is left: {left}");

        for id in [&*small.id, "bak_hurry"] {
            inside(&deploy, "echo dog > picture; echo > log");
            bring_back(&world, id).await;
            assert_eq!(inside(&deploy, "sha256sum *"), before, "{id}");
        }
    });
}
