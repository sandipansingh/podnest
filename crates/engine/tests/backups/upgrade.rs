//! Another version of a database, and an empty one, with a real Docker.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    sync::mpsc::{Receiver, channel},
};

use podnest_actions::areas::databases::{
    EmptyDatabase, GoBackToVersion, SetPassword, Upgrade, UpgradeDatabase, volume_in_use, way_back,
};
use podnest_db::entities::volumes;

use super::*;

const NEW_PASSWORD: &str = "a-new-password";

async fn one_db() -> (tempfile::TempDir, Db) {
    // What differs here is the engine. The rows are tested on both databases in the actions.
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let db = Db::connect(&url).await.unwrap();
    (folder, db)
}

impl Shop {
    fn to(&self, version: &str) -> UpgradeDatabase {
        UpgradeDatabase::new(&*self.service, version, None, &*self.store)
    }

    async fn saved(&self) -> (services::Model, database_rows::Model, String) {
        let db = self.engine.cx.db.read();
        let service = services::Entity::find_by_id(&self.service).one(db).await.unwrap().unwrap();
        let row = database_rows::Entity::find().one(db).await.unwrap().unwrap();
        let volume = volume_in_use(db, &service).await.unwrap().id;
        (service, row, volume)
    }

    fn databases(&self) -> Databases {
        let cx = &self.engine.cx;
        let host = LocalHost::new("/var/run/docker.sock".into(), &self.engine.config);
        Databases::new(cx.db.clone(), cx.secrets.clone(), Arc::new(host))
    }

    fn image(&self) -> String {
        docker(&["inspect", "-f", "{{.Config.Image}}", &self.name]).unwrap()
    }

    fn container(&self) -> String {
        docker(&["inspect", "-f", "{{.Id}}", &self.name]).unwrap()
    }

    /// Nothing of an update is left, apart from the volume of before.
    async fn left_only(&self, volumes_left: usize) {
        let label = format!("label=dev.podnest.environment={}", self.environment);
        let names = docker(&["ps", "-a", "--filter", &label, "--format", "{{.Names}}"]).unwrap();
        assert_eq!(names, self.name);
        let volumes = docker(&["volume", "ls", "-q", "--filter", &label]).unwrap();
        assert_eq!(volumes.lines().count(), volumes_left, "{volumes}");
        let rows = volumes::Entity::find().all(self.engine.cx.db.read()).await.unwrap();
        assert_eq!(rows.len(), volumes_left);
    }

    async fn refuses_the_update(&self, to: &str, reason: &str) {
        let (before, container) = (self.saved().await, self.container());
        self.run(self.to(to)).await;
        let error = self.work_on_all().await.unwrap();
        assert!(error.contains(reason) && error.contains("nothing was changed"), "{error}");
        assert_eq!(self.saved().await, before);
        assert_eq!(self.container(), container);
        self.holds("first");
        self.left_only(1).await;
    }

    /// The one that waits.
    async fn upgrade(&self) -> Upgrade {
        let jobs = jobs::Entity::find().order_by_desc(jobs::Column::Id);
        let job = jobs.one(self.engine.cx.db.read()).await.unwrap().unwrap();
        serde_json::from_value(job.payload.0).unwrap()
    }
}

async fn goes_to_a_newer_version(sample: &'static Sample, from: &str, to: &str) {
    println!("engine: {} {from} to {to}", sample.engine);
    let (_folder, db) = one_db().await;
    let mut shop = Shop::of_version(db, sample, Some(from)).await;
    shop.write("first");
    let old_image = shop.image();

    shop.run(shop.to(to)).await;
    assert_eq!(shop.work_on_all().await, None);
    let (service, row, _) = shop.saved().await;
    assert_eq!(row.version, to);
    assert_ne!(shop.image(), old_image);
    shop.holds("first");
    shop.left_only(2).await;
    let backup = shop.rows().await.pop().unwrap();
    assert_eq!((backup.state, backup.reason), (BackupState::Done, BackupReason::BeforeUpdate));

    // Used as always.
    shop.write("second");
    shop.run(SetPassword::new(&*shop.service, Some(Secret::from(NEW_PASSWORD))).unwrap()).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.password = NEW_PASSWORD;
    shop.holds("second");
    docker(&["rm", "-f", &shop.name]).unwrap();
    shop.databases().repair(LOCAL_SERVER).await.unwrap();
    shop.holds("second");

    // Back to the old one, which still knew the old password, and forward again.
    let back = way_back(shop.engine.cx.db.read(), &service).await.unwrap().unwrap();
    assert_eq!(back.version, from);
    let go = |volume_id: &str| GoBackToVersion {
        id: shop.service.clone(),
        volume_id: volume_id.to_owned(),
    };
    let (_, _, new_volume) = shop.saved().await;
    shop.run(go(&back.volume_id)).await;
    assert_eq!(shop.work_on_all().await, None);
    assert_eq!(shop.image(), old_image);
    shop.holds("first");
    shop.run(go(&new_volume)).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.holds("second");
    shop.write("third");
    shop.holds("third");
    shop.left_only(2).await;
}

macro_rules! newer {
    ($($test:ident: $sample:expr, $from:literal, $to:literal;)*) => {$(
        #[tokio::test]
        async fn $test() {
            const SAMPLE: &Sample = &$sample;
            goes_to_a_newer_version(SAMPLE, $from, $to).await;
        }
    )*};
}

newer! {
    postgres_goes_to_a_newer_version: POSTGRES, "17", "18";
    mysql_goes_to_a_newer_version: MYSQL, "8.4", "9.7";
    mariadb_goes_to_a_newer_version: MARIADB, "11.8", "12.3";
    clickhouse_goes_to_a_newer_version: CLICKHOUSE, "26.3", "26.8";
    redis_goes_to_a_newer_version: REDIS, "7.4", "8";
    valkey_goes_to_a_newer_version: Sample { engine: "valkey", ..REDIS }, "8.1", "9";
    mongodb_goes_to_a_newer_version: MONGODB, "7.0", "8.0";
}

/// A new volume has to become one too, or its apps cannot use transactions any more.
#[tokio::test]
async fn a_replica_set_of_mongodb_stays_one() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &MONGODB, Some("7.0")).await;
    shop.settings(json!({ "options": { "replication.replSetName": "podnest" } })).await;
    shop.databases().apply(&shop.service).await.unwrap();
    let transaction = || {
        let script = r#"HOME=/root mongosh --quiet --norc -u "$1" -p "$2" --authenticationDatabase \
            admin "$3" --eval 'const s = db.getMongo().startSession(); s.startTransaction();
            s.getDatabase(db.getName()).t.insertOne({}); s.abortTransaction(); print("works")'"#;
        assert_eq!(shop.client(script, "").as_deref(), Ok("works"));
    };
    shop.write("first");
    transaction();
    shop.run(shop.to("8.0")).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.holds("first");
    transaction();
    shop.run(EmptyDatabase::new(&*shop.service)).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.write("second");
    transaction();
}

async fn is_emptied_and_comes_back(sample: &'static Sample) {
    println!("engine: {}", sample.engine);
    let (_folder, db) = one_db().await;
    let mut shop = Shop::new(db, sample).await;
    shop.write("first");
    let image = shop.image();
    let (_, row, first) = shop.saved().await;

    shop.run(EmptyDatabase::new(&*shop.service)).await;
    assert_eq!(shop.work_on_all().await, None);
    // The same address and password, but no data.
    assert_ne!(shop.client(sample.read, "").as_deref(), Ok("first"));
    shop.write("second");
    shop.holds("second");
    assert_eq!((shop.image(), shop.saved().await.1), (image, row));
    shop.left_only(2).await;

    // Back to the data, with the password of now.
    shop.run(SetPassword::new(&*shop.service, Some(Secret::from(NEW_PASSWORD))).unwrap()).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.password = NEW_PASSWORD;
    let second = shop.saved().await.2;
    for (volume_id, value) in [(first, "first"), (second, "second")] {
        shop.run(GoBackToVersion { id: shop.service.clone(), volume_id }).await;
        assert_eq!(shop.work_on_all().await, None);
        shop.holds(value);
    }
    shop.left_only(2).await;
}

#[tokio::test]
async fn postgres_is_emptied_and_comes_back() {
    is_emptied_and_comes_back(&POSTGRES).await;
}

#[tokio::test]
async fn others_are_emptied_and_come_back() {
    for sample in [&MARIADB, &MONGODB, &REDIS] {
        is_emptied_and_comes_back(sample).await;
    }
}

/// What a copy would lose, or what the new version does not take, is found out while the database
/// runs.
#[tokio::test]
async fn an_update_that_cannot_work_changes_nothing() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    shop.refuses_the_update("99", "was not found").await;

    let sql = |sql: &str| {
        let script = format!(r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "{sql}""#);
        shop.client(&script, "").unwrap();
    };
    for (make, name, drop) in [
        ("CREATE DATABASE reports", "the database reports", "DROP DATABASE reports"),
        ("CREATE ROLE reader", "the user reader", "DROP ROLE reader"),
        ("ALTER SYSTEM SET work_mem = '8MB'", "ALTER SYSTEM", "ALTER SYSTEM RESET ALL"),
    ] {
        sql(make);
        shop.refuses_the_update("18", name).await;
        sql(drop);
    }

    // The new version does not know this setting any more.
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("16")).await;
    shop.settings(json!({ "options": { "old_snapshot_threshold": "60" } })).await;
    shop.databases().apply(&shop.service).await.unwrap();
    shop.write("first");
    shop.refuses_the_update("17", "old_snapshot_threshold").await;
}

#[tokio::test]
async fn others_say_what_a_copy_leaves_out_too() {
    for (sample, make, name) in [
        (&MYSQL, r#"mysql -u root -e "CREATE DATABASE reports""#, "the database reports"),
        (
            &MYSQL,
            r#"mysql -u root -e "ALTER USER root@localhost IDENTIFIED BY 'mine'""#,
            "a password of the user root",
        ),
        (&MARIADB, r#"mariadb -u root -e "CREATE USER reader""#, "the user reader@%"),
        (
            &MONGODB,
            r#"HOME=/root mongosh --quiet --norc -u "$1" -p "$2" --authenticationDatabase admin reports \
                --eval 'db.t.insertOne({})'"#,
            "the database reports",
        ),
        (
            &CLICKHOUSE,
            r#"CLICKHOUSE_PASSWORD="$2" clickhouse-client --user "$1" -q "CREATE DATABASE reports""#,
            "the database reports",
        ),
    ] {
        let (_folder, db) = one_db().await;
        let shop = Shop::new(db, sample).await;
        let open = shop.databases().open(&shop.service).await.unwrap();
        let command = open.engine.left_out(&open.spec).unwrap();
        let host = LocalHost::new("/var/run/docker.sock".into(), &shop.engine.config);
        let list = async || {
            let out = podnest_engine::host::Host::exec_with(&host, &shop.name, &command).await;
            let out = out.unwrap();
            assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.err));
            String::from_utf8(out.out).unwrap()
        };
        assert_eq!(list().await, "", "{}", sample.engine);
        shop.client(make, "").unwrap();
        assert_eq!(list().await.trim(), name, "{}", sample.engine);
    }
}

/// Waits until the update has begun to fill the new volume, or until the database of now is offline.
async fn copies(shop: &Shop, upgrade: &Upgrade) {
    for _ in 0..1200 {
        let mode = docker(&["inspect", "-f", "{{.HostConfig.NetworkMode}}", &shop.name]);
        if mode.is_ok_and(|mode| mode == "none")
            && docker(&["volume", "inspect", &upgrade.volume_id]).is_ok()
        {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("the update never got there");
}

/// engine is killed while the data is copied.
#[tokio::test]
async fn a_crash_during_an_update_loses_nothing() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    shop.run(shop.to("18")).await;
    let upgrade = shop.upgrade().await;
    let engine = shop.engine.clone();
    let again = upgrade.clone();
    let working = tokio::spawn(async move {
        Backups::new(&engine).upgrade(&again, &CancellationToken::new()).await
    });
    copies(&shop, &upgrade).await;
    working.abort();
    working.await.unwrap_err();

    // The repair brings the old one back, and people go on with it.
    let repaired = shop.databases().repair(LOCAL_SERVER).await.unwrap();
    assert!(repaired.failed.is_empty(), "{repaired:?}");
    assert_eq!(shop.saved().await.1.version, "17");
    shop.holds("first");
    shop.write("second");

    // Then the queue tries it again, with the data of now.
    assert_eq!(shop.work_on_all().await, None);
    assert_eq!(shop.saved().await.1.version, "18");
    shop.holds("second");
    shop.left_only(2).await;

    // Killed right after the new version counted: the rest is an ordinary change.
    docker(&["rm", "-f", &shop.name]).unwrap();
    Backups::new(&shop.engine).upgrade(&upgrade, &CancellationToken::new()).await.unwrap();
    assert_eq!(shop.work_on_all().await, None);
    shop.holds("second");
}

/// What somebody makes after the first look.
#[tokio::test]
async fn a_user_made_during_an_update_is_not_lost() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    shop.run(shop.to("18")).await;
    let make = async {
        while shop.rows().await.pop().unwrap().state != BackupState::Done {
            sleep(Duration::from_millis(20)).await;
        }
        shop.client(r#"psql -XqU "$1" -d "$3" -c "CREATE ROLE reader""#, "").unwrap();
    };
    let (error, ()) = tokio::join!(shop.work_on_all(), make);
    let error = error.unwrap();
    assert!(error.contains("the user reader") && error.contains("runs again"), "{error}");
    assert_eq!(shop.saved().await.1.version, "17");
    shop.holds("first");
    shop.left_only(1).await;
}

/// The new version starts with its network, but does not answer. An app may have used it before that.
#[tokio::test]
async fn a_new_version_that_hangs_keeps_its_volume() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &MYSQL, Some("8.4")).await;
    shop.write("first");
    shop.run(shop.to("9.7")).await;
    let upgrade = shop.upgrade().await;
    let backups = Backups::new(&shop.engine).waiting_at_most(Duration::from_secs(40));
    let hang = async {
        let new = "mysql:9.7 true podnest-";
        let format = "{{.Config.Image}} {{.State.Running}} {{.HostConfig.NetworkMode}}";
        loop {
            let now = docker(&["inspect", "-f", format, &shop.name]);
            if now.is_ok_and(|now| now.starts_with(new)) {
                break docker(&["pause", &shop.name]).unwrap();
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    let stop = CancellationToken::new();
    let (done, _) = tokio::join!(backups.upgrade(&upgrade, &stop), hang);
    let error = done.unwrap_err().public_message();
    assert!(error.contains("kept for 7 days") && error.contains("runs again"), "{error}");
    let (service, row, _) = shop.saved().await;
    assert_eq!(row.version, "8.4");
    shop.holds("first");
    shop.left_only(2).await;
    let back = way_back(shop.engine.cx.db.read(), &service).await.unwrap().unwrap();
    assert_eq!((back.version.as_str(), back.volume_id), ("9.7", upgrade.volume_id));
}

/// The new version has all the data, but then it cannot start.
#[tokio::test]
async fn a_new_version_that_does_not_start_is_taken_back() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut row = shop.saved().await.1.into_active_model();
    row.public_port = Set(Some(port.into()));
    let tx = shop.engine.cx.db.begin_write().await.unwrap();
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    shop.databases().apply(&shop.service).await.unwrap();

    shop.run(shop.to("18")).await;
    let upgrade = shop.upgrade().await;
    let take_port = async {
        copies(&shop, &upgrade).await;
        std::net::TcpListener::bind(("0.0.0.0", port)).unwrap()
    };
    let (error, taken) = tokio::join!(shop.work_on_all(), take_port);
    let error = error.unwrap();
    assert!(error.contains("did not work") && error.contains("has all its data"), "{error}");
    assert_eq!(shop.saved().await.1.version, "17");
    drop(taken);
    let repaired = shop.databases().repair(LOCAL_SERVER).await.unwrap();
    assert!(repaired.failed.is_empty(), "{repaired:?}");
    shop.holds("first");
    shop.left_only(1).await;
}

/// An app goes on saving during the whole update. Whatever the database confirmed is there afterwards.
#[tokio::test]
async fn what_an_app_saves_during_an_update_is_not_lost() {
    let (_folder, db) = one_db().await;
    let shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    let app = format!("{}-app", shop.name);
    let network = format!("podnest-{}", shop.environment);
    let label = format!("dev.podnest.environment={}", shop.environment);
    let script = r#"
        psql -XqAt -c 'CREATE TABLE saved (n int)'
        n=0
        while true; do
            n=$((n + 1))
            psql -XqAt -c "INSERT INTO saved VALUES ($n)" 2> /dev/null && echo "$n"
        done"#;
    let [user, database] = &shop.login;
    let env = [
        format!("PGHOST={}", shop.name),
        format!("PGUSER={user}"),
        format!("PGDATABASE={database}"),
        format!("PGPASSWORD={PASSWORD}"),
        "PGCONNECT_TIMEOUT=1".to_owned(),
    ];
    let mut command = vec!["run", "-d", "--init", "--name", &app, "--network", &network];
    command.extend(["--label", &label]);
    command.extend(env.iter().flat_map(|env| ["-e", env]));
    docker(&[&command[..], &["postgres:17", "bash", "-c", script]].concat()).unwrap();

    shop.run(shop.to("18")).await;
    assert_eq!(shop.work_on_all().await, None);
    let confirmed = || -> Vec<u32> {
        docker(&["logs", &app]).unwrap().lines().map(|line| line.parse().unwrap()).collect()
    };
    let at_the_end = confirmed().len();
    for _ in 0..100 {
        if confirmed().len() > at_the_end + 5 {
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    docker(&["stop", "-t", "1", &app]).unwrap();
    let confirmed = confirmed();
    assert!(confirmed.len() > at_the_end, "the app goes on with the new version");
    let saved = shop.client(r#"psql -XqAtU "$1" -d "$3" -c "SELECT n FROM saved""#, "").unwrap();
    let saved: std::collections::HashSet<u32> =
        saved.lines().map(|line| line.parse().unwrap()).collect();
    let lost: Vec<_> = confirmed.iter().filter(|n| !saved.contains(n)).collect();
    assert!(lost.is_empty(), "lost {lost:?} of {}", confirmed.len());
    println!("{} saved, {at_the_end} of them until the update was done", confirmed.len());
}

/// The old volume knows only the old password. Killed on the way back, there may be no container left
/// that shows it.
#[tokio::test]
async fn an_older_password_never_gets_a_network() {
    let (_folder, db) = one_db().await;
    let mut shop = Shop::of_version(db, &POSTGRES, Some("17")).await;
    shop.write("first");
    shop.run(shop.to("18")).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.run(SetPassword::new(&*shop.service, Some(Secret::from(NEW_PASSWORD))).unwrap()).await;
    assert_eq!(shop.work_on_all().await, None);
    shop.password = NEW_PASSWORD;

    let (service, ..) = shop.saved().await;
    let back = way_back(shop.engine.cx.db.read(), &service).await.unwrap().unwrap();
    shop.run(GoBackToVersion { id: shop.service.clone(), volume_id: back.volume_id }).await;
    docker(&["rm", "-f", &shop.name]).unwrap();
    let mut events = Events::listen();
    assert_eq!(shop.work_on_all().await, None);
    shop.holds("first");

    let first = events.next(|[kind, action, id, name, _]| {
        (kind == "container" && action == "create" && name == shop.name).then(|| id.to_owned())
    });
    let network = events.next(|[kind, action, _, name, container]| {
        (kind == "network" && action == "connect" && container == first).then(|| name.to_owned())
    });
    assert_eq!(network, "none");
}

/// What Docker does, from now on. It forgets what is over within seconds if there is much to do.
struct Events {
    program: Child,
    lines: Receiver<String>,
}

impl Events {
    fn listen() -> Self {
        // From a moment ago, because the program needs a moment to begin.
        let since = docker(&["info", "-f", "{{.SystemTime}}"]).unwrap();
        let format = "{{.Type}}|{{.Action}}|{{.Actor.ID}}|{{.Actor.Attributes.name}}|\
                      {{.Actor.Attributes.container}}";
        let mut program = Command::new("docker")
            .args(["events", "--since", since.trim(), "--format", format])
            .args(["--filter", "event=create", "--filter", "event=connect"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(program.stdout.take().unwrap());
        let (to, lines) = channel();
        std::thread::spawn(move || {
            output.lines().map_while(Result::ok).try_for_each(|line| to.send(line))
        });
        Self { program, lines }
    }

    /// Waits for the first one that fits, after those that were looked at before.
    fn next(&mut self, fits: impl Fn([&str; 5]) -> Option<String>) -> String {
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(30)).expect("no such event");
            let parts: Vec<_> = line.split('|').collect();
            if let Some(found) = parts.try_into().ok().and_then(&fits) {
                return found;
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.program.kill().ok();
        self.program.wait().ok();
    }
}
