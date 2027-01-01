//! Databases inside Compose projects, backed up and restored while the project runs. They need Docker.

mod world;

use std::{fs, process::Command};

use podnest_actions::{
    areas::{
        backups::{
            BackupFromFile, CreateBackup, CreatePlan, CreateStore, Fields, RestoreData,
            VerifyBackup, dump_file,
        },
        compose::{CreateCompose, Stack},
        deploys::CreateDeploy,
    },
    run as act,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{alerts, backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState, StoreKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::backups::Backups;
use tokio::{
    io::AsyncReadExt,
    time::{Duration, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use world::{World, docker, run, runs};

struct Sample {
    image: &'static str,
    env: &'static str,
    /// `TEXT` stands for the text.
    write: &'static str,
    read: &'static str,
    /// The program that makes copies, and what turns its output into something that cannot be loaded.
    program: &'static str,
    spoil: &'static str,
}

const POSTGRES: Sample = Sample {
    image: "postgres:17-alpine",
    env: "POSTGRES_PASSWORD: s3cret",
    write: "psql -U postgres -c 'CREATE TABLE IF NOT EXISTS t (v text)' -c 'DELETE FROM t' \
            -c \"INSERT INTO t VALUES ('TEXT')\"",
    read: "psql -U postgres -Atc 'SELECT v FROM t'",
    program: "pg_dump",
    spoil: "head -c 700",
};
const MYSQL: Sample = Sample {
    image: "mysql:8.4",
    env: "MYSQL_ROOT_PASSWORD: s3cret, MYSQL_DATABASE: shop",
    write: "MYSQL_PWD=s3cret mysql shop -e \"CREATE TABLE IF NOT EXISTS t (v text); DELETE FROM t; \
            INSERT INTO t VALUES ('TEXT')\"",
    read: "MYSQL_PWD=s3cret mysql shop -NBe 'SELECT v FROM t'",
    program: "mysqldump",
    // Only the last statement is wrong, so the tables are gone and there again by then.
    spoil: "sed '$i NOT A STATEMENT;'",
};
const MARIADB: Sample = Sample {
    image: "mariadb:11.8",
    env: "MARIADB_ROOT_PASSWORD: s3cret, MARIADB_DATABASE: shop",
    write: "MYSQL_PWD=s3cret mariadb shop -e \"CREATE TABLE IF NOT EXISTS t (v text); DELETE FROM t; \
            INSERT INTO t VALUES ('TEXT')\"",
    read: "MYSQL_PWD=s3cret mariadb shop -NBe 'SELECT v FROM t'",
    program: "mariadb-dump",
    spoil: "sed '$i NOT A STATEMENT;'",
};
const MONGODB: Sample = Sample {
    image: "mongo:8.0",
    env: "MONGO_INITDB_ROOT_USERNAME: me, MONGO_INITDB_ROOT_PASSWORD: s3cret",
    write: "mongosh --quiet -u me -p s3cret --eval \"db = db.getSiblingDB('shop'); db.t.drop(); \
            db.t.insertOne({ v: 'TEXT' })\"",
    read: "mongosh --quiet -u me -p s3cret --eval \"db.getSiblingDB('shop').t.findOne().v\"",
    program: "mongodump",
    spoil: "head -c 100",
};

struct Shop<'a> {
    world: &'a World,
    sample: &'static Sample,
    id: String,
    store: String,
    places: tempfile::TempDir,
}

fn file(sample: &Sample) -> String {
    format!(
        r#"
services:
  web: {{ image: "busybox:1.37", init: true, command: "sleep 3600" }}
  db:
    image: {}
    environment: {{ {} }}
    volumes: [ "data:/data", "own:/var/lib/own" ]
volumes: {{ data: {{}}, own: {{}} }}
"#,
        sample.image, sample.env
    )
}

impl<'a> Shop<'a> {
    async fn new(world: &'a World, sample: &'static Sample) -> Self {
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let new = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(new).await.id;
        let mut shop = Self { world, sample, id: String::new(), store, places };
        shop.id = shop.project("shop", sample).await;
        shop
    }

    async fn project(&self, name: &str, sample: &Sample) -> String {
        let mut stack = Stack::new(file(sample));
        stack.web = Vec::new();
        let new = CreateCompose::new(&self.world.environment, name, stack);
        let id = self.world.act(new).await.id;
        self.deploy(&id).await;
        id
    }

    async fn deploy(&self, id: &str) {
        self.world.remember_images(id);
        let deploy = self.world.act(CreateDeploy::new(id, None)).await.id;
        self.world.finish().await;
        assert_eq!(self.world.deploy(&deploy).await.reason, None);
    }

    fn sh(&self, id: &str, script: &str) -> String {
        docker(&["exec", &format!("{id}-db"), "bash", "-c", script])
    }

    fn write(&self, id: &str, text: &str) {
        // While the images set themselves up, they do not answer here.
        let port = match self.sample.program {
            "pg_dump" => 5432,
            "mongodump" => 27017,
            _ => 3306,
        };
        let answers = format!("(< /dev/tcp/127.0.0.2/{port}) 2> /dev/null");
        let (db, wait) = (format!("{id}-db"), format!("until {answers}; do sleep 0.5; done"));
        let waited = Command::new("docker").args(["exec", &db, "bash", "-c", &wait]).output();
        if !waited.unwrap().status.success() {
            // It stopped while it set itself up. Only its own log says why.
            let state = docker(&["inspect", "-f", "{{json .State}}", &db]);
            let log = Command::new("docker").args(["logs", "--tail", "60", &db]).output().unwrap();
            panic!(
                "{db} stopped: {state}\n{}{}",
                String::from_utf8_lossy(&log.stdout),
                String::from_utf8_lossy(&log.stderr)
            );
        }
        self.sh(id, &self.sample.write.replace("TEXT", text));
    }

    fn holds(&self, id: &str, text: &str) {
        assert_eq!(self.sh(id, self.sample.read), text);
    }

    /// Changes whenever something stops or is made again.
    fn starts(&self) -> String {
        let names = ["web", "db"].map(|name| format!("{}-{name}", self.id));
        docker(&["inspect", "-f", "{{.Id}} {{.State.StartedAt}}", &names[0], &names[1]])
    }

    /// From now on, copies are useless although the program ends well.
    fn spoil(&self) {
        let Sample { program, spoil, .. } = self.sample;
        docker(&[
            "exec",
            "-u",
            "root",
            &format!("{}-db", self.id),
            "bash",
            "-c",
            &format!(
                "place=$(command -v {program}); cp -L $place $place.real; rm $place; \
                 printf '%s\\n' '#!/bin/bash' '[ \"$1\" != --version ] || exec '$place'.real --version' \
                 \"$place.real \\\"\\$@\\\" | {spoil}\" > $place; chmod 755 $place",
                spoil = spoil.replace('$', "\\$")
            ),
        ]);
    }

    fn mend(&self) {
        let script = format!("place=$(command -v {}); mv $place.real $place", self.sample.program);
        docker(&["exec", "-u", "root", &format!("{}-db", self.id), "bash", "-c", &script]);
    }

    async fn errors(&self) -> Vec<String> {
        let jobs = jobs::Entity::find().all(self.world.cx.db.read()).await.unwrap();
        // Messages lead nowhere here.
        let jobs = jobs.into_iter().filter(|job| job.payload.0["handler"] != "notify");
        jobs.filter_map(|job| job.error).collect()
    }

    async fn rows(&self) -> Vec<backups::Model> {
        let rows = backups::Entity::find().order_by_asc(backups::Column::Id);
        rows.all(self.world.cx.db.read()).await.unwrap()
    }

    async fn backup(&self) -> backups::Model {
        // Without a word about being offline, because it is not.
        let new = CreateBackup::new(&self.id, &self.store).only(Some("db".into()));
        self.world.act(new).await;
        self.world.finish().await;
        self.rows().await.pop().unwrap()
    }

    /// What a person gets who downloads it, and what its name ends with.
    async fn download(&self, id: &str) -> (&'static str, Vec<u8>) {
        let backups = Backups::new(&self.world.engine);
        let (ending, mut data) = backups.for_people(id).await.unwrap();
        let mut all = Vec::new();
        data.read_to_end(&mut all).await.unwrap();
        (ending.unwrap(), all)
    }

    /// Sends a file as `web` does. Returns its backup, and why it could not be read.
    async fn load(&self, file: &[u8], database: Option<&str>) -> (backups::Model, Option<String>) {
        let action = BackupFromFile::new(&self.id, &self.store)
            .only(Some("db".into()), database.map(str::to_owned));
        let id = action.id().to_owned();
        let path = dump_file(&self.world.engine.config.data_dir, &self.id, &id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, file).unwrap();
        self.world.act(action).await;
        self.world.finish().await;
        assert!(!path.exists(), "the file is removed");
        assert_eq!(runs(&format!("check-{id}-file")), None);
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let jobs = jobs.all(self.world.cx.db.read()).await.unwrap();
        let job = jobs.into_iter().find(|job| job.payload.0["backup_id"] == *id).unwrap();
        let row = backups::Entity::find_by_id(&id).one(self.world.cx.db.read()).await;
        (row.unwrap().unwrap(), job.error)
    }

    /// Returns what is wrong with a backup.
    async fn check(&self, id: &str) -> Option<String> {
        // Podnest checks new backups by itself too, and may be a moment faster.
        let check = VerifyBackup { id: id.to_owned() };
        match act(&self.world.cx, &self.world.team.owner, check).await {
            Ok(_) => {}
            Err(error) => assert!(error.to_string().contains("already being checked"), "{error}"),
        }
        self.world.finish().await;
        assert_eq!(runs(&format!("check-{id}")), None);
        let row = backups::Entity::find_by_id(id).one(self.world.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        assert!(row.verified_at.is_some(), "the check could not be done");
        row.verify_result
    }

    /// Returns why it failed.
    async fn restore(&self, id: &str, into: Option<&str>) -> Option<String> {
        let restore = RestoreData::new(id, false).into_service(into.map(str::to_owned));
        self.world.act(restore).await;
        self.world.finish().await;
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .order_by_desc(jobs::Column::Id);
        let job = jobs.one(self.world.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.state == JobState::Failed, job.error.is_some());
        job.error
    }
}

async fn comes_back(world: &World, sample: &'static Sample) {
    let shop = Shop::new(world, sample).await;
    let id = &*shop.id;
    shop.write(id, "first");
    let before = shop.starts();

    let made = shop.backup().await;
    assert_eq!(made.state, BackupState::Done, "{:?}", shop.errors().await);
    let place = made.location.unwrap();
    assert!(place.starts_with("shop.db.db/"), "{place}");
    let bytes = fs::read(shop.places.path().join(place)).unwrap();
    assert!(!bytes.windows(16).any(|part| part == b"podnest_database"), "it is not encrypted");
    assert_eq!(shop.check(&made.id).await, None);

    // For a person's computer, it is a file of the database's own program.
    let (ending, file) = shop.download(&made.id).await;
    let (wanted, start): (_, &[u8]) = match sample.program {
        "pg_dump" => ("dump", b"PGDMP"),
        "mongodump" => ("archive.gz", b"\x1f\x8b"),
        _ => ("sql.gz", b"\x1f\x8b"),
    };
    assert_eq!(ending, wanted);
    assert!(file.starts_with(start));

    shop.write(id, "second");
    // It can go back from there.
    let (loaded, error) = shop.load(&file, None).await;
    assert_eq!((loaded.state, error), (BackupState::Done, None));
    assert_eq!((loaded.reason, loaded.part.as_deref()), (BackupReason::Upload, Some("db")));
    assert!(loaded.location.as_ref().unwrap().starts_with("shop.files.db.db/"));
    assert!(loaded.verified_at.is_some() && loaded.verify_result.is_none(), "it was also checked");
    shop.holds(id, "second");
    assert_eq!(shop.restore(&loaded.id, None).await, None);
    shop.holds(id, "first");
    shop.write(id, "second");

    assert_eq!(shop.restore(&made.id, None).await, None);
    shop.holds(id, "first");

    // The data from right before can come back too.
    let copy = shop.rows().await.pop().unwrap();
    assert_eq!((copy.reason, copy.state), (BackupReason::BeforeRestore, BackupState::Done));
    assert_eq!(copy.part.as_deref(), Some("db"));
    assert_eq!(shop.restore(&copy.id, None).await, None);
    shop.holds(id, "second");
    assert_eq!(shop.starts(), before, "the project was offline");

    // Data that cannot be loaded.
    shop.spoil();
    let bad = shop.backup().await;
    assert_eq!(bad.state, BackupState::Done);
    shop.mend();
    let wrong = shop.check(&bad.id).await.expect("a reason");
    assert!(wrong.contains("could not be restored"), "{wrong}");
    let error = shop.restore(&bad.id, None).await.expect("an error");
    assert!(error.contains("The database has its data from right before again."), "{error}");
    shop.holds(id, "second");
    assert_eq!(shop.starts(), before, "the project was offline");
}

#[test]
fn postgres_comes_back_while_the_project_runs() {
    run(both(|db| async move { comes_back(&World::on(db).await, &POSTGRES).await }));
}

#[test]
fn mysql_comes_back_while_the_project_runs() {
    run(async { comes_back(&World::new().await, &MYSQL).await });
}

#[test]
fn mariadb_comes_back_while_the_project_runs() {
    run(async { comes_back(&World::new().await, &MARIADB).await });
}

#[test]
fn mongodb_comes_back_while_the_project_runs() {
    run(async { comes_back(&World::new().await, &MONGODB).await });
}

/// What can go wrong around it, with one project.
#[test]
fn nothing_changes_if_a_backup_does_not_fit_or_is_not_complete() {
    run(async {
        let mut world = World::new().await;
        world.has_dashboard();
        world.wants(serde_json::json!(["backup.*"])).await;
        let shop = Shop::new(&world, &POSTGRES).await;
        let id = &*shop.id;
        shop.write(id, "first");
        let made = shop.backup().await;

        // With two databases in it, a download is an archive. The program of PostgreSQL reads both.
        shop.sh(id, "psql -U postgres -c 'CREATE DATABASE \"my blog\"'");
        shop.sh(id, "psql -U postgres -d 'my blog' -c 'CREATE TABLE posts (v text)'");
        let two = shop.backup().await;
        let (ending, file) = shop.download(&two.id).await;
        assert_eq!(ending, "zip");
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("two.zip"), file).unwrap();
        let unzip = ["-m", "zipfile", "-e", "two.zip", "."];
        let out = Command::new("python3").args(unzip).current_dir(&folder).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        for (name, table) in [("my-blog", "posts"), ("postgres", "t")] {
            let file = folder.path().join(format!("{name}.dump"));
            docker(&["cp", file.to_str().unwrap(), &format!("{id}-db:/tmp/{name}.dump")]);
            let holds = shop.sh(id, &format!("pg_restore --list /tmp/{name}.dump"));
            assert!(holds.contains(&format!("TABLE public {table} ")), "{holds}");
        }
        // Such a file goes only where a person says.
        let blog = fs::read(folder.path().join("my-blog.dump")).unwrap();
        let (row, error) = shop.load(&blog, None).await;
        assert_eq!(row.state, BackupState::Failed);
        let error = error.unwrap();
        assert!(error.contains("several databases: my blog, postgres."), "{error}");
        shop.sh(id, "psql -U postgres -d 'my blog' -c 'DROP TABLE posts'");
        let (loaded, error) = shop.load(&blog, Some("my blog")).await;
        assert_eq!((loaded.state, error), (BackupState::Done, None));
        assert_eq!(shop.restore(&loaded.id, None).await, None);
        shop.sh(id, "psql -U postgres -v ON_ERROR_STOP=1 -d 'my blog' -c 'SELECT * FROM posts'");
        shop.holds(id, "first");
        let (row, error) = shop.load(b"SELECT 1;", Some("my blog")).await;
        assert_eq!(row.state, BackupState::Failed);
        assert!(error.unwrap().contains("no tables"));
        shop.sh(id, "psql -U postgres -c 'DROP DATABASE \"my blog\"'");

        // Another project with the same kind of database, and one with another kind.
        let copy = shop.project("copy", &POSTGRES).await;
        shop.write(&copy, "of the copy");
        assert_eq!(shop.restore(&made.id, Some(&copy)).await, None);
        shop.holds(&copy, "first");
        shop.holds(id, "first");
        let other = shop.project("other", &MARIADB).await;
        let error = shop.restore(&made.id, Some(&other)).await.expect("an error");
        assert!(error.contains("This backup holds PostgreSQL, and db is MariaDB."), "{error}");
        assert!(error.contains("So nothing was changed."), "{error}");

        // The program for copies ends in the middle, and says so.
        let saved = || fs::read_dir(shop.places.path().join("shop.db.db")).unwrap().count();
        let before = saved();
        let db = format!("{id}-db");
        let script = "place=$(command -v pg_dump); cp -L $place $place.real; rm $place; \
                      printf '%s\\n' '#!/bin/bash' \"$place.real \\\"\\$@\\\" | head -c 100; echo oops >&2; exit 3\" \
                      > $place; chmod 755 $place";
        docker(&["exec", "-u", "root", &db, "bash", "-c", script]);
        assert_eq!(shop.backup().await.state, BackupState::Failed);
        let error = shop.errors().await.pop().unwrap();
        assert!(error.contains("oops"), "{error}");
        assert_eq!(saved(), before, "something is left");
        // Without a copy of the data of now, it is not replaced.
        shop.write(id, "second");
        let error = shop.restore(&made.id, None).await.expect("an error");
        assert!(error.contains("So nothing was changed."), "{error}");
        shop.holds(id, "second");
        shop.mend();

        // A plan of its own. The team hears about this database by name.
        let plan = CreatePlan::new(
            id.to_owned(),
            shop.store.clone(),
            "0 3 * * *".into(),
            None,
            Some(1),
            None,
        );
        let plan = world.act(plan.only(Some("db".into()))).await.id;
        let backups = Backups::new(&world.engine);
        let day = async || {
            world.team.clock.advance(std::time::Duration::from_secs(24 * 60 * 60));
            backups.start_due().await.unwrap();
            world.finish().await;
            shop.rows().await.pop().unwrap()
        };
        let planned = day().await;
        assert_eq!((planned.part.as_deref(), planned.state), (Some("db"), BackupState::Done));
        docker(&["stop", &db]);
        assert_eq!(day().await.state, BackupState::Failed);
        let error = shop.errors().await.pop().unwrap();
        assert!(error.contains("The database db does not run."), "{error}");
        let told = alerts::Entity::find().filter(alerts::Column::Rule.starts_with("backup"));
        let told = told.all(world.cx.db.read()).await.unwrap();
        let told: Vec<_> = told.iter().map(|alert| &*alert.rule).collect();
        assert_eq!(told, [format!("backup.failed:db:{plan}")]);
        let told = world.told_of("backup.failed").await.pop().unwrap();
        assert_eq!(told["facts"], World::place());
        assert_eq!(told["url"], format!("https://podnest.test/compose/{id}"));
        docker(&["start", &db]);
        shop.write(id, "third");
        assert_eq!(day().await.state, BackupState::Done);

        // engine was killed in the middle: the copy from before is there, and the data is half.
        let copy = shop.backup().await;
        shop.write(id, "half");
        let stop = CancellationToken::new();
        backups.restore(&made.id, Some(&copy.id), None, true, &stop).await.unwrap();
        shop.holds(id, "first");
        // Again, and now what was asked for cannot be read any more.
        shop.write(id, "half");
        let file = shop.places.path().join(made.location.unwrap());
        fs::write(&file, b"nothing").unwrap();
        let error = backups.restore(&made.id, Some(&copy.id), None, true, &stop).await.unwrap_err();
        let error = error.public_message();
        assert!(error.contains("has its data from right before again"), "{error}");
        shop.holds(id, "third");
    });
}

/// An app that never ends its work keeps the tables locked.
#[test]
fn a_restore_that_waits_for_an_app_ends_and_restarts_only_the_database() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, &MARIADB).await;
        let id = &*shop.id;
        shop.write(id, "first");
        let made = shop.backup().await;
        shop.write(id, "second");
        let db = format!("{id}-db");
        let holds = "MYSQL_PWD=s3cret mariadb shop -e \"START TRANSACTION; SELECT * FROM t; \
                     SELECT SLEEP(3000)\"";
        // What MariaDB still has to tidy up after a write waits for the table as well. It asks for it
        // without a pause, so the container would look as if it worked.
        let tidy = "MYSQL_PWD=s3cret mariadb -Ne 'SHOW GLOBAL STATUS' | \
                    grep -c '^Innodb_history_list_length[[:space:]]0$'; true";
        let is_tidy = async || {
            while shop.sh(id, tidy) == "0" {
                sleep(Duration::from_millis(100)).await;
            }
        };
        is_tidy().await;
        docker(&["exec", "-d", &db, "sh", "-c", holds]);
        let sleeps = "MYSQL_PWD=s3cret mariadb -Ne 'SHOW PROCESSLIST' | grep -c SLEEP; true";
        while shop.sh(id, sleeps) == "0" {
            sleep(Duration::from_millis(100)).await;
        }
        let web = format!("{id}-web");
        let since = || docker(&["inspect", "-f", "{{.Id}} {{.State.StartedAt}}", &web]);
        let before = since();

        let copy = shop.backup().await;
        let backups = Backups::new(&world.engine).still_at_most(Duration::from_secs(5));
        let stop = CancellationToken::new();
        let restored = backups.restore(&made.id, Some(&copy.id), None, false, &stop);
        let error = timeout(Duration::from_secs(150), restored).await.unwrap().unwrap_err();
        let error = error.public_message();
        assert!(error.contains("Nothing moved"), "{error}");
        assert!(error.contains("has its data from right before again"), "{error}");
        shop.holds(id, "second");
        assert_eq!(since(), before, "the rest of the project was offline");
        assert_eq!(shop.restore(&made.id, None).await, None);
        shop.holds(id, "first");

        // A backup does not wait for ever either.
        shop.write(id, "second");
        let copy = shop.backup().await;
        let locks = "MYSQL_PWD=s3cret mariadb shop -e 'LOCK TABLES t WRITE; SELECT SLEEP(3000)'";
        is_tidy().await;
        docker(&["exec", "-d", &db, "sh", "-c", locks]);
        while shop.sh(id, sleeps) == "0" {
            sleep(Duration::from_millis(100)).await;
        }
        let new = CreateBackup::new(id, &shop.store).only(Some("db".into()));
        world.act(new).await;
        let late = shop.rows().await.pop().unwrap();
        let making = timeout(Duration::from_secs(60), backups.make(&late.id, &stop));
        let error = making.await.unwrap().unwrap_err().public_message();
        assert!(error.contains("Nothing moved"), "{error}");

        // engine is killed while the copy is loaded. What it started goes on in the container.
        {
            let restored = backups.restore(&made.id, Some(&copy.id), None, false, &stop);
            let waits = async {
                let drops =
                    "MYSQL_PWD=s3cret mariadb -Ne 'SHOW PROCESSLIST' | grep -c 'DROP DATA'; true";
                while shop.sh(id, drops) == "0" {
                    sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::select! {
                restored = restored => panic!("it was not killed: {restored:?}"),
                () = waits => {}
            }
        }
        let since = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &db]);
        let before = since();
        backups.restore(&made.id, Some(&copy.id), None, true, &stop).await.unwrap();
        assert_ne!(since(), before, "both went on together");
        shop.holds(id, "first");
    });
}

/// MariaDB can use a whole core while it waits for a table, so it does not look still. Then it is
/// MariaDB itself that gives up, and the lock must be gone before the data from before is put back.
#[test]
fn a_restore_that_mariadb_gives_up_puts_the_data_back() {
    const HURRIED: Sample = Sample {
        env: "MARIADB_ROOT_PASSWORD: s3cret, MARIADB_DATABASE: shop, PODNEST_LOCK_LIMIT: 2",
        ..MARIADB
    };
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, &HURRIED).await;
        let id = &*shop.id;
        shop.write(id, "first");
        let made = shop.backup().await;
        shop.write(id, "second");
        let holds = "MYSQL_PWD=s3cret mariadb shop -e \"START TRANSACTION; SELECT * FROM t; \
                     SELECT SLEEP(3000)\"";
        docker(&["exec", "-d", &format!("{id}-db"), "sh", "-c", holds]);
        let sleeps = "MYSQL_PWD=s3cret mariadb -Ne 'SHOW PROCESSLIST' | grep -c SLEEP; true";
        while shop.sh(id, sleeps) == "0" {
            sleep(Duration::from_millis(100)).await;
        }
        let copy = shop.backup().await;
        let stop = CancellationToken::new();
        let backups = Backups::new(&world.engine);
        let restored = backups.restore(&made.id, Some(&copy.id), None, false, &stop);
        let error = timeout(Duration::from_secs(150), restored).await.unwrap().unwrap_err();
        let error = error.public_message();
        assert!(error.contains("Lock wait timeout exceeded"), "{error}");
        assert!(error.contains("An app may keep a table locked"), "{error}");
        assert!(error.contains("has its data from right before again"), "{error}");
        shop.holds(id, "second");
    });
}
