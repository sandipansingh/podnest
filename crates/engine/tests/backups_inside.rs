//! Databases inside Compose projects, backed up and restored while the project runs. They need Docker.

mod world;

use std::fs;

use podnest_actions::areas::{
    backups::{CreateBackup, CreatePlan, CreateStore, Fields, RestoreData, VerifyBackup},
    compose::{ChangeCompose, CreateCompose, Stack},
    deploys::CreateDeploy,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{alerts, backups, jobs},
    kinds::{BackupReason, BackupState, JobKind, JobState, StoreKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::backups::Backups;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use world::{World, docker, run, runs};

struct Sample {
    image: &'static str,
    env: &'static str,
    /// `VALUE` stands for the text.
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
            -c \"INSERT INTO t VALUES ('VALUE')\"",
    read: "psql -U postgres -Atc 'SELECT v FROM t'",
    program: "pg_dump",
    spoil: "head -c 700",
};
const MYSQL: Sample = Sample {
    image: "mysql:8.4",
    env: "MYSQL_ROOT_PASSWORD: s3cret, MYSQL_DATABASE: shop",
    write: "MYSQL_PWD=s3cret mysql shop -e \"CREATE TABLE IF NOT EXISTS t (v text); DELETE FROM t; \
            INSERT INTO t VALUES ('VALUE')\"",
    read: "MYSQL_PWD=s3cret mysql shop -NBe 'SELECT v FROM t'",
    program: "mysqldump",
    // Only the last statement is wrong, so the tables are gone and there again by then.
    spoil: "sed '$i NOT A STATEMENT;'",
};
const MARIADB: Sample = Sample {
    image: "mariadb:11.8",
    env: "MARIADB_ROOT_PASSWORD: s3cret, MARIADB_DATABASE: shop",
    write: "MYSQL_PWD=s3cret mariadb shop -e \"CREATE TABLE IF NOT EXISTS t (v text); DELETE FROM t; \
            INSERT INTO t VALUES ('VALUE')\"",
    read: "MYSQL_PWD=s3cret mariadb shop -NBe 'SELECT v FROM t'",
    program: "mariadb-dump",
    spoil: "sed '$i NOT A STATEMENT;'",
};
const MONGODB: Sample = Sample {
    image: "mongo:8.0",
    env: "MONGO_INITDB_ROOT_USERNAME: me, MONGO_INITDB_ROOT_PASSWORD: s3cret",
    write: "mongosh --quiet -u me -p s3cret --eval \"db = db.getSiblingDB('shop'); db.t.drop(); \
            db.t.insertOne({ v: 'VALUE' })\"",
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
        let mut stack = Stack::new(&file(sample));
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
        self.sh(id, &format!("until {answers}; do sleep 0.5; done"));
        self.sh(id, &self.sample.write.replace("VALUE", text));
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
        jobs.into_iter().filter_map(|job| job.error).collect()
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
