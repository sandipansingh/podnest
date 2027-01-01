//! Backups with a real Docker and real databases. Everything a test makes is removed when it ends.

#[path = "backups/left_out.rs"]
mod left_out;
#[path = "backups/preview_data.rs"]
mod preview_data;
#[path = "backups/upgrade.rs"]
mod upgrade;
#[path = "backups/verify.rs"]
mod verify;

#[path = "backups/files.rs"]
mod files;
#[path = "backups/storage.rs"]
mod storage;
#[path = "backups/versity.rs"]
mod versity;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use podnest_actions::{
    Action, LOCAL_SERVER, Outcome,
    areas::{
        backups::{
            ChangePlan, CreateBackup, CreatePlan, CreateStore, DeleteBackup, DeletePlan, Fields,
            PODNEST, PlanEdit, RestoreData, Schedule, StopBackup, held_data, is_own,
        },
        databases::{CreateDatabase, NewDatabase},
        projects::CreateProject,
    },
    run,
    testing::Team,
    undo,
};
use podnest_core::{
    Clock, Config, ContainerCommand, ContainerSpec, Error, Result, Secret, created_at_ms, new_id,
};
use podnest_db::{
    Db,
    entities::{backup_plans, backups, databases as database_rows, environments, jobs, services},
    kinds::{BackupReason, BackupState, JobKind, JobState, StoreKind},
    queue,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine,
    backups::Backups,
    build::Builder,
    databases::Databases,
    host::LocalHost,
    routes::Caddy,
    work::{Every, Handler},
};
use podnest_integrations::{
    Kind, Label, Provider, all,
    databases::{DatabaseEngine, DbSpec},
};
use serde_json::json;
use tokio::{
    io::AsyncReadExt,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const PASSWORD: &str = "p%41s's\"$w/@:#?";

fn docker(args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
    if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
}

/// How to write and read one value with the engine's own client, inside the container. In a script,
/// `$1` is the user, `$2` the password, `$3` the database, `$4` the value and `$5` the URL.
struct Sample {
    engine: &'static str,
    write: &'static str,
    read: &'static str,
}

const POSTGRES: Sample = Sample {
    engine: "postgres",
    write: r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "
        CREATE TABLE IF NOT EXISTS t (v text); TRUNCATE t; INSERT INTO t VALUES ('$4')""#,
    read: r#"psql -XqAtU "$1" -d "$3" -c "SELECT v FROM t""#,
};

const REDIS: Sample = Sample {
    engine: "redis",
    write: r#"REDISCLI_AUTH="$2" redis-cli --user "$1" set t "$4""#,
    read: r#"REDISCLI_AUTH="$2" redis-cli --user "$1" get t"#,
};

const MYSQL: Sample = Sample {
    engine: "mysql",
    write: r#"MYSQL_PWD="$2" mysql -u"$1" "$3" -e "
        CREATE TABLE IF NOT EXISTS t (v text); TRUNCATE t; INSERT INTO t VALUES ('$4')""#,
    read: r#"MYSQL_PWD="$2" mysql -u"$1" "$3" -Ne "SELECT v FROM t""#,
};

const MARIADB: Sample = Sample {
    engine: "mariadb",
    write: r#"MYSQL_PWD="$2" mariadb -u"$1" "$3" -e "
        CREATE TABLE IF NOT EXISTS t (v text); TRUNCATE t; INSERT INTO t VALUES ('$4')""#,
    read: r#"MYSQL_PWD="$2" mariadb -u"$1" "$3" -Ne "SELECT v FROM t""#,
};

const CLICKHOUSE: Sample = Sample {
    engine: "clickhouse",
    write: r#"CLICKHOUSE_PASSWORD="$2" clickhouse-client --user "$1" --database "$3" --multiquery "
        CREATE OR REPLACE TABLE t (v String) ORDER BY v; INSERT INTO t VALUES ('$4')""#,
    read: r#"CLICKHOUSE_PASSWORD="$2" clickhouse-client --user "$1" --database "$3" \
        -q "SELECT v FROM t""#,
};

const MONGODB: Sample = Sample {
    engine: "mongodb",
    write: r#"HOME=/root V="$4" mongosh --quiet --norc -u "$1" -p "$2" \
        --authenticationDatabase admin "$3" \
        --eval 'db.t.drop(); db.t.insertOne({ v: process.env.V })'"#,
    read: r#"HOME=/root mongosh --quiet --norc -u "$1" -p "$2" --authenticationDatabase admin "$3" \
        --eval 'db.t.find().toArray().map((row) => row.v).join()'"#,
};

/// Its image has no client, but Perl.
const LIBSQL: Sample = Sample {
    engine: "libsql",
    write: r#"
        sql() { printf '{"type":"execute","stmt":{"sql":"%s"}}' "$1"; }
        body="{\"requests\":[$(sql 'DROP TABLE IF EXISTS t'),$(sql 'CREATE TABLE t (v text)')"
        body="$body,$(sql "INSERT INTO t VALUES ('$4')")]}"
        perl -MIO::Socket::INET -e '
            my ($token, $body) = @ARGV;
            my $to = IO::Socket::INET->new(PeerAddr => "127.0.0.1:8080") or die "no answer";
            print $to "POST /v2/pipeline HTTP/1.0\r\nHost: db\r\nAuthorization: Bearer $token\r\n",
                "Content-Length: ", length($body), "\r\n\r\n", $body;
            my $answer = join "", <$to>;
            die $answer if $answer !~ /^HTTP\S+ 200 / || $answer =~ /"type":"error"/;
        ' "${5#*authToken=}" "$body""#,
    read: r#"
        perl -MIO::Socket::INET -e '
            my ($token) = @ARGV;
            my $body = q({"requests":[{"type":"execute","stmt":{"sql":"SELECT v FROM t"}}]});
            my $to = IO::Socket::INET->new(PeerAddr => "127.0.0.1:8080") or die "no answer";
            print $to "POST /v2/pipeline HTTP/1.0\r\nHost: db\r\nAuthorization: Bearer $token\r\n",
                "Content-Length: ", length($body), "\r\n\r\n", $body;
            my $answer = join "", <$to>;
            $answer =~ /"value":"([^"]*)"/ or die $answer;
            print $1;
        ' "${5#*authToken=}""#,
};

const SQLITE: Sample = Sample {
    engine: "sqlite",
    write: r#"python3 -c '
import sqlite3, sys
db = sqlite3.connect("/data/%s.db" % sys.argv[1])
db.execute("CREATE TABLE IF NOT EXISTS t (v)")
db.execute("DELETE FROM t")
db.execute("INSERT INTO t VALUES (?)", sys.argv[2:])
db.commit()' "$3" "$4""#,
    read: r#"python3 -c '
import sqlite3, sys
db = sqlite3.connect("/data/%s.db" % sys.argv[1])
print(db.execute("SELECT v FROM t").fetchone()[0])' "$3""#,
};

/// PostgreSQL whose restore destroys everything halfway, once, if it finds the file `/tmp/break`. If
/// it finds `/tmp/slow`, it stands still for a while.
const FRAGILE: Sample = Sample { engine: "fragile", ..POSTGRES };
const BREAK: &str = r#"
if [ -e /tmp/break ]; then
    rm /tmp/break
    psql -XqU "$1" -d "$2" -c 'DROP TABLE t'
    echo "it broke halfway with $PGPASSWORD$POSTGRES_PASSWORD" >&2
    exit 1
fi
shift 2
if [ -e /tmp/slow ]; then
    rm /tmp/slow
    sleep 3
fi
exec "$@"
"#;

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: FRAGILE.engine,
        name: "Fragile",
        label: Label::Experimental,
        fields: &[],
        open: |_| Ok(Box::new(Fragile(podnest_integrations::open("postgres", Default::default())?))),
    }
}

struct Fragile(Box<dyn DatabaseEngine>);

impl DatabaseEngine for Fragile {
    fn versions(&self) -> &'static [&'static str] {
        self.0.versions()
    }
    fn port(&self) -> u16 {
        self.0.port()
    }
    fn supports_tls(&self) -> bool {
        self.0.supports_tls()
    }
    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        self.0.container(db)
    }
    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        self.0.ready(db)
    }
    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        self.0.dump(db)
    }
    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        let mut command = self.0.restore(db);
        let first = ["sh", "-c", BREAK, "break", &db.username, &db.database].map(String::from);
        command.args.splice(0..0, first);
        command
    }
    fn check(&self, db: &DbSpec) -> ContainerCommand {
        self.0.check(db)
    }
    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        self.0.set_password(db, new)
    }
    fn url(&self, db: &DbSpec) -> Secret {
        self.0.url(db)
    }
}

/// An install with one running database, and a folder that keeps backups.
struct Shop {
    engine: Arc<Engine>,
    team: Team,
    environment: String,
    service: String,
    store: String,
    name: String,
    /// The user and the name of the database.
    login: [String; 2],
    url: String,
    password: &'static str,
    folder: tempfile::TempDir,
    sample: &'static Sample,
}

impl Shop {
    async fn new(db: Db, sample: &'static Sample) -> Self {
        Self::of_version(db, sample, None).await
    }

    async fn of_version(db: Db, sample: &'static Sample, version: Option<&str>) -> Self {
        let (cx, team) = Team::new(db).await;
        let folder = tempfile::tempdir().unwrap();
        let config = Config {
            data_dir: folder.path().join("data"),
            caddy_socket: folder.path().join("caddy.sock"),
            ..Config::default()
        };
        let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config));
        let caddy = Caddy::new(config.caddy_socket.clone());
        // Never started, because nothing is built here.
        let builder = Builder::new("podnest-test-backups", Duration::from_secs(1)).unwrap();
        let engine =
            Arc::new(Engine::new(cx.clone(), config, host.clone(), caddy, Arc::new(builder)));

        let mut shop = Self {
            engine,
            team,
            environment: String::new(),
            service: String::new(),
            store: String::new(),
            name: String::new(),
            login: Default::default(),
            url: String::new(),
            password: PASSWORD,
            folder,
            sample,
        };
        shop.run(CreateProject::new(&shop.team.id, "Shop")).await;
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        shop.environment = environment.id;
        // Containers of tests that run at the same time must not share a name.
        let name = new_id("shop").replace('_', "-");
        let new = NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name,
            engine: sample.engine.into(),
            version: version.map(str::to_owned),
            // Long, because a short name can turn up in an encrypted file by chance.
            username: Some("shop_owner".into()),
            password: Some(Secret::from(PASSWORD)),
            ..Default::default()
        };
        shop.service = shop.run(CreateDatabase::new(new).unwrap()).await.id;
        shop.store = shop.add_store("places").await;
        let mut databases = Databases::new(cx.db.clone(), cx.secrets.clone(), host);
        databases.patience = Duration::from_secs(120);
        let open = databases.open(&shop.service).await.unwrap();
        shop.url = open.engine.url(&open.spec).expose().to_owned();
        let image = open.engine.container(&open.spec).unwrap().image;
        if docker(&["image", "inspect", &image]).is_err() {
            docker(&["pull", "-q", &image]).unwrap();
        }
        databases.apply(&shop.service).await.unwrap();
        // Done by hand just now.
        let tx = cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let row = services::Entity::find_by_id(&shop.service).one(cx.db.read()).await.unwrap();
        shop.name = row.unwrap().slug;
        let row = database_rows::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        shop.login = [row.username, row.database_name].map(Option::unwrap_or_default);
        shop
    }

    async fn add_store(&self, name: &str) -> String {
        let folder = self.folder.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        let folder = Secret::from(folder.to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let kind = StoreKind::Local;
        self.run(CreateStore::new(self.team.id.clone(), kind, name.into(), settings)).await.id
    }

    async fn run<A: Action>(&self, action: A) -> A::Output {
        match run(&self.engine.cx, &self.team.owner, action).await.unwrap() {
            Outcome::Done { value, .. } => value,
            Outcome::Waiting { .. } => panic!("it waits for approval"),
        }
    }

    async fn settings(&self, settings: serde_json::Value) {
        let tx = self.engine.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&self.service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.settings = Set(Json(settings));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn client(&self, script: &str, value: &str) -> std::result::Result<String, String> {
        let [user, database] = &self.login;
        let command = ["exec", &self.name, "sh", "-c", script, "client"];
        docker(&[&command[..], &[user, self.password, database, value, &self.url]].concat())
    }

    #[track_caller]
    fn write(&self, value: &str) {
        self.client(self.sample.write, value).unwrap();
    }

    #[track_caller]
    fn holds(&self, value: &str) {
        assert_eq!(self.client(self.sample.read, "").as_deref(), Ok(value));
    }

    /// Runs the jobs that wait, one after the other, as engine does. Returns why the last failed.
    async fn work(&self) -> Option<String> {
        self.work_on(&[JobKind::Backup, JobKind::Restore, JobKind::Verify]).await
    }

    /// Also the changes of databases, which most tests make themselves.
    async fn work_on_all(&self) -> Option<String> {
        self.work_on(&[
            JobKind::Backup,
            JobKind::Restore,
            JobKind::Verify,
            JobKind::Update,
            JobKind::Upgrade,
        ])
        .await
    }

    async fn work_on(&self, kinds: &[JobKind]) -> Option<String> {
        let (cx, mut last) = (&self.engine.cx, None);
        loop {
            let mut claimed = None;
            for &kind in kinds {
                if claimed.is_none() {
                    let worker = &self.engine.worker;
                    claimed = queue::claim(&cx.db, &*cx.clock, worker, LOCAL_SERVER, kind, 9)
                        .await
                        .unwrap();
                }
            }
            let Some(job) = claimed else { return last };
            let (id, tries) = (job.id.clone(), job.tries);
            let handler = inventory::iter::<Handler>
                .into_iter()
                .find(|one| one.kind == job.kind && job.payload["handler"] == one.name)
                .expect("a handler");
            let done = (handler.run)(self.engine.clone(), job, CancellationToken::new()).await;
            last = done.err().map(|error| error.public_message());
            queue::finish(&cx.db, &*cx.clock, &id, &self.engine.worker, tries, last.clone())
                .await
                .unwrap();
        }
    }

    /// A finished backup.
    async fn backup(&self) -> backups::Model {
        let id = self.run(CreateBackup::new(&self.service, &self.store)).await.id;
        assert_eq!(self.work().await, None);
        self.row(&id).await
    }

    /// Restores it through the action and the job, and returns why it failed.
    async fn restore(&self, id: &str) -> Option<String> {
        self.run(RestoreData::new(id, false)).await;
        self.work().await
    }

    async fn rows(&self) -> Vec<backups::Model> {
        let rows = backups::Entity::find().order_by_asc(backups::Column::Id);
        rows.all(self.engine.cx.db.read()).await.unwrap()
    }

    async fn row(&self, id: &str) -> backups::Model {
        self.rows().await.into_iter().find(|row| row.id == id).unwrap()
    }

    fn file(&self, row: &backups::Model) -> PathBuf {
        self.folder.path().join("places").join(row.location.as_ref().unwrap())
    }

    /// All files in the store, also half ones.
    fn files(&self) -> usize {
        fs::read_dir(self.folder.path().join("places").join(&self.name))
            .map_or(0, |files| files.count())
    }

    fn backups(&self) -> Backups<'_> {
        Backups::new(&self.engine)
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        let label = format!("label=dev.podnest.environment={}", self.environment);
        for (list, remove) in [
            (vec!["ps", "-aq"], vec!["rm", "-fv"]),
            (vec!["volume", "ls", "-q"], vec!["volume", "rm"]),
            (vec!["network", "ls", "-q"], vec!["network", "rm"]),
        ] {
            let list = [list, vec!["--filter", &label]].concat();
            for id in docker(&list).unwrap_or_default().lines() {
                docker(&[remove.clone(), vec![id]].concat()).ok();
            }
        }
    }
}

/// One test for each engine that Podnest offers. A new one needs a line here, or a test fails.
macro_rules! engines {
    ($($(#[$note:meta])* $test:ident: $sample:expr,)*) => {
        const SAMPLES: &[Sample] = &[$($sample),*];
        $(
            $(#[$note])*
            #[tokio::test]
            async fn $test() {
                both(|db| gets_its_data_back(db, &$sample)).await;
            }
        )*
    };
}

engines! {
    postgres_gets_its_data_back: POSTGRES,
    mysql_gets_its_data_back: MYSQL,
    mariadb_gets_its_data_back: MARIADB,
    clickhouse_gets_its_data_back: CLICKHOUSE,
    redis_gets_its_data_back: REDIS,
    valkey_gets_its_data_back: Sample { engine: "valkey", ..REDIS },
    keydb_gets_its_data_back: Sample { engine: "keydb", ..REDIS },
    mongodb_gets_its_data_back: MONGODB,
    sqlite_gets_its_data_back: SQLITE,
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    libsql_gets_its_data_back: LIBSQL,
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    dragonfly_gets_its_data_back: Sample { engine: "dragonfly", ..REDIS },
}

#[test]
fn every_engine_has_a_test() {
    let offered = all().into_iter().filter(|one| one.kind == Kind::Databases).map(|one| one.id);
    for id in offered.filter(|id| *id != FRAGILE.engine) {
        assert!(SAMPLES.iter().any(|sample| sample.engine == id), "{id} has no test");
    }
}

/// The promise of this whole area: made, restored and checked.
async fn gets_its_data_back(db: Db, sample: &'static Sample) {
    println!("engine: {}", sample.engine);
    let shop = Shop::new(db, sample).await;
    shop.write("first");
    let made = shop.backup().await;
    assert_eq!(made.state, BackupState::Done);
    let file = fs::read(shop.file(&made)).unwrap();
    assert_eq!(made.size_bytes, Some(file.len() as i64));
    assert_eq!(made.checksum.as_ref().map(String::len), Some(64));
    // Random bytes hold three letters such as `app` now and then, but not five.
    let texts = ["first", "PGDMP", &shop.login[0], PASSWORD];
    for text in texts.into_iter().filter(|text| text.len() > 4) {
        let found = file.windows(text.len()).any(|part| part == text.as_bytes());
        assert!(!found, "{text} can be read in the file");
    }

    shop.write("second");
    assert_eq!(shop.restore(&made.id).await, None);
    shop.holds("first");

    // The data from right before was kept, and can be brought back too.
    let before = shop.rows().await.pop().unwrap();
    assert_eq!((before.state, before.reason), (BackupState::Done, BackupReason::BeforeRestore));
    assert_eq!(shop.restore(&before.id).await, None);
    shop.holds("second");
    // Still usable, not only readable.
    shop.write("third");
    shop.holds("third");
}

#[tokio::test]
async fn a_damaged_backup_changes_nothing() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        let good = fs::read(shop.file(&made)).unwrap();

        let mut changed = good.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        for wrong in [&changed[..], &good[..good.len() - 20], b""] {
            fs::write(shop.file(&made), wrong).unwrap();
            let error = shop.restore(&made.id).await.unwrap();
            assert!(error.contains("nothing was changed"), "{error}");
            shop.holds("second");
        }
        fs::remove_file(shop.file(&made)).unwrap();
        shop.restore(&made.id).await.unwrap();
        shop.holds("second");

        fs::write(shop.file(&made), good).unwrap();
        assert_eq!(shop.restore(&made.id).await, None);
        shop.holds("first");
    })
    .await;
}

/// An app that holds a table would make it wait for a day, and nobody could restore anything else on
/// this server meanwhile.
#[tokio::test]
async fn a_restore_that_waits_for_nothing_ends() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let waits = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 <<'SQL'
            CREATE FUNCTION waits(v text) RETURNS text IMMUTABLE LANGUAGE plpgsql AS $$
            BEGIN IF current_setting('app.quick', true) IS NULL THEN PERFORM pg_sleep(3000); END IF;
            RETURN v; END $$;
            SET app.quick = 'yes';
            CREATE INDEX waits_index ON t (waits(v));
SQL"#;
        shop.client(waits, "").unwrap();
        let made = shop.backup().await;
        shop.client(r#"psql -XqU "$1" -d "$3" -c "DROP INDEX waits_index""#, "").unwrap();
        shop.write("second");

        let before = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let backups = shop.backups().still_at_most(Duration::from_secs(5));
        let stop = CancellationToken::new();
        let restored = backups.try_restore(&made.id, Some(&before), None, false, &stop);
        let Err(failed) = timeout(Duration::from_secs(120), restored).await.unwrap() else {
            panic!("it did not wait");
        };
        let error = failed.error.public_message();
        assert!(error.contains("Nothing moved"), "{error}");
        assert!(error.contains("has its data from right before again"), "{error}");
        assert!(failed.kept);
        shop.holds("second");
    })
    .await;
}

/// The copy has two letters for each byte of it, and `megabytes` are then more than this database
/// usually takes at once. With the memory `little`, Linux would end it in the middle of the restore.
async fn a_large_row_comes_back(sample: &'static Sample, megabytes: u32, little: &str) {
    both(|db| async move {
        let shop = Shop::new(db, sample).await;
        let memory = |size: &str| {
            docker(&["update", "--memory", size, "--memory-swap", size, &shop.name]).unwrap();
        };
        memory("2g");
        let client = format!(r#"MYSQL_PWD="$2" {} -u"$1" "$3" -Ne "$4""#, sample.engine);
        let sql = |sql: &str| shop.client(&client, sql).unwrap();
        sql(&format!(
            "CREATE TABLE files (id int PRIMARY KEY, raw longblob);
             INSERT INTO files VALUES (1, repeat(unhex(sha2('a', 512)), {megabytes} * 16384)), (2, 'b')"
        ));
        let state = || sql("SELECT id, length(raw), sha2(raw, 256) FROM files ORDER BY id");
        let (before, made) = (state(), shop.backup().await);
        sql("DELETE FROM files");
        assert_eq!(shop.restore(&made.id).await, None);
        assert_eq!(state(), before);

        sql("DELETE FROM files WHERE id = 2");
        memory(little);
        let copy = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let (backups, stop) = (shop.backups(), CancellationToken::new());
        let failed = backups.try_restore(&made.id, Some(&copy), None, false, &stop).await;
        let failed = failed.unwrap_err();
        let error = failed.error.public_message();
        assert!(error.contains("too little memory"), "{error:.500}");
        assert!(error.ends_with("Nothing was changed."), "{error:.500}");
        assert!(failed.kept);
        assert_eq!(sql("SELECT id FROM files"), "1");
    })
    .await;
}

#[tokio::test]
async fn a_large_row_comes_back_to_mysql_or_nothing_changes() {
    a_large_row_comes_back(&MYSQL, 40, "900m").await;
}

#[tokio::test]
async fn a_large_row_comes_back_to_mariadb_or_nothing_changes() {
    a_large_row_comes_back(&MARIADB, 12, "300m").await;
}

/// Some databases have the whole copy in the container and load it from there, also without engine.
async fn crash_and_restore(given_up: bool) {
    both(|db| async move {
        let shop = Shop::new(db, &MYSQL).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        let before = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let stop = CancellationToken::new();

        // The first try waits for this lock, so that engine can crash in the middle.
        let holds = r#"MYSQL_PWD="$2" mysql -u"$1" "$3" -e "
            START TRANSACTION; SELECT * FROM t; SELECT SLEEP(3000)""#;
        let [user, database] = &shop.login;
        let command = ["exec", "-d", &shop.name, "sh", "-c", holds, "app", user, PASSWORD];
        docker(&[&command[..], &[database]].concat()).unwrap();
        let shows = async |text: &str| {
            let list = r#"MYSQL_PWD="$2" mysql -u"$1" -Ne "SHOW FULL PROCESSLIST""#;
            while !shop.client(list, "").unwrap().contains(text) {
                sleep(Duration::from_millis(100)).await;
            }
        };
        shows("SLEEP(3000)").await;
        let backups = shop.backups();
        let first = backups.restore(&made.id, Some(&before), None, false, &stop);
        tokio::select! {
            ended = first => panic!("it did not wait: {ended:?}"),
            () = shows("metadata lock") => {}
        }
        let old = docker(&["inspect", "-f", "{{.Id}}", &shop.name]).unwrap();
        let before = if given_up {
            let tx = shop.engine.cx.db.begin_write().await.unwrap();
            let job = jobs::ActiveModel {
                id: Set(new_id("job")),
                kind: Set(JobKind::Restore),
                payload: Set(Json(json!({ "handler": "backups.restore" }))),
                state: Set(JobState::Failed),
                server_id: Set(LOCAL_SERVER.into()),
                group_key: Set(Some(shop.service.clone())),
                run_at: Set(1),
                error: Set(Some("It was interrupted 2 times, so it was stopped.".into())),
                ..Default::default()
            };
            jobs::Entity::insert(job).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id
        } else {
            before
        };

        let second = backups.restore(&made.id, Some(&before), None, !given_up, &stop);
        timeout(Duration::from_secs(120), second).await.unwrap().unwrap();
        shop.holds("first");
        assert_ne!(docker(&["inspect", "-f", "{{.Id}}", &shop.name]).unwrap(), old);
    })
    .await;
}

#[tokio::test]
async fn a_second_try_ends_what_the_first_one_left_running() {
    crash_and_restore(false).await;
}

/// Then a person orders the next one, which is a new job.
#[tokio::test]
async fn a_restore_ends_what_one_that_was_given_up_left_running() {
    crash_and_restore(true).await;
}

/// All teams share the places for backups on a server, so one that waits must not keep its place.
#[tokio::test]
async fn a_backup_that_waits_for_nothing_ends() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let holds = r#"psql -XqU "$1" -d "$2" -c "
            BEGIN; LOCK TABLE t; SELECT pg_sleep(3000)""#;
        let [user, database] = &shop.login;
        docker(&["exec", "-d", &shop.name, "sh", "-c", holds, "app", user, database]).unwrap();
        let sleeps = r#"psql -XAtU "$1" -d "$3" -c "
            SELECT count(*) FROM pg_locks WHERE mode = 'AccessExclusiveLock' AND relation = 't'::regclass""#;
        while shop.client(sleeps, "").unwrap().trim() != "1" {
            sleep(Duration::from_millis(100)).await;
        }

        let id = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let backups = shop.backups().still_at_most(Duration::from_secs(5));
        let stop = CancellationToken::new();
        let made = timeout(Duration::from_secs(60), backups.make(&id, &stop)).await.unwrap();
        let error = made.unwrap_err().public_message();
        assert!(error.contains("Nothing moved"), "{error}");
        let row = shop.rows().await.into_iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.state, BackupState::Failed);
        assert!(backups.read(&id).await.is_err(), "a part of it is still there");

        let ends = r#"psql -XAtU "$1" -d "$3" -c "
            SELECT pg_terminate_backend(pid) FROM pg_stat_activity
            WHERE query LIKE '%pg_sleep(3000)' AND pid <> pg_backend_pid()""#;
        shop.client(ends, "").unwrap();
        shop.backup().await;
    })
    .await;
}

/// Data can hold a program that never ends.
#[tokio::test]
async fn work_on_a_backup_ends_even_if_it_is_busy() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let busy = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 <<'SQL'
            CREATE FUNCTION busy(v text) RETURNS text IMMUTABLE LANGUAGE plpgsql AS $$
            BEGIN WHILE current_setting('app.quick', true) IS NULL LOOP END LOOP; RETURN v; END $$;
            SET app.quick = 'yes';
            CREATE INDEX busy_index ON t (busy(v));
SQL"#;
        shop.client(busy, "").unwrap();
        let made = shop.backup().await;
        shop.client(r#"psql -XqU "$1" -d "$3" -c "DROP INDEX busy_index""#, "").unwrap();
        shop.write("second");
        let backups = shop.backups().busy_at_most(Duration::from_secs(20));
        let stop = CancellationToken::new();

        let checked = timeout(Duration::from_secs(90), backups.verify(&made.id, &stop)).await;
        let error = checked.unwrap().unwrap_err().public_message();
        assert!(error.contains("It took more than"), "{error}");
        let check = format!("name=check-{}", made.id);
        assert_eq!(docker(&["ps", "-aq", "--filter", &check]).unwrap().trim(), "");

        let before = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let Err(failed) = backups.try_restore(&made.id, Some(&before), None, false, &stop).await
        else {
            panic!("it did not run for ever");
        };
        let error = failed.error.public_message();
        assert!(failed.kept && error.contains("It took more than"), "{error}");
        shop.holds("second");
    })
    .await;
}

/// Such as to build an index, long after the last byte has arrived.
#[tokio::test]
async fn a_restore_that_works_for_long_does_not_end() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let slow = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 <<'SQL'
            CREATE FUNCTION slow(v text) RETURNS text IMMUTABLE LANGUAGE plpgsql AS $$
            DECLARE until timestamptz := clock_timestamp() + interval '8 seconds';
            BEGIN WHILE clock_timestamp() < until LOOP END LOOP; RETURN v; END $$;
            CREATE INDEX ON t (slow(v));
SQL"#;
        shop.client(slow, "").unwrap();
        let made = shop.backup().await;
        let plan = CreatePlan::new(
            PODNEST.into(),
            shop.store.clone(),
            "0 3 * * *".into(),
            None,
            None,
            None,
        );
        shop.run(plan).await;
        let backups = shop.backups().still_at_most(Duration::from_secs(2));
        let stop = CancellationToken::new();
        let start = Instant::now();
        backups.restore(&made.id, None, None, false, &stop).await.unwrap();
        assert!(start.elapsed() > Duration::from_secs(8), "{:?}", start.elapsed());
        shop.holds("first");
        // Podnest remembers it, and saves that at once.
        let held = held_data(shop.engine.cx.db.read(), &shop.service).await.unwrap().unwrap();
        assert_eq!(held.backup_id, made.id);
        let own = shop.rows().await.pop().unwrap();
        assert!(own.state == BackupState::Queued && is_own(&own), "{own:?}");
        // And not again for every restore that follows.
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        let mut done = own.clone().into_active_model();
        done.state = Set(BackupState::Done);
        done.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for _ in 0..2 {
            assert_eq!(shop.restore(&made.id).await, None);
        }
        let later = shop.rows().await.into_iter().filter(is_own).collect::<Vec<_>>();
        let [_, later] = &later[..] else { panic!("{later:?}") };
        let jobs = jobs::Entity::find().all(shop.engine.cx.db.read()).await.unwrap();
        let job = jobs.iter().find(|job| job.payload.0["backup_id"] == *later.id).unwrap();
        assert!(job.run_at > created_at_ms(&own.id).unwrap() + 59 * 60_000, "{job:?}");
    })
    .await;
}

#[tokio::test]
async fn a_restore_that_breaks_halfway_puts_the_data_back() {
    both(|db| async move {
        let shop = Shop::new(db, &FRAGILE).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        docker(&["exec", &shop.name, "touch", "/tmp/break"]).unwrap();
        let error = shop.restore(&made.id).await.unwrap();
        assert!(error.contains("it broke halfway"), "{error}");
        assert!(error.contains("has its data from right before again"), "{error}");
        assert!(!error.contains(PASSWORD), "{error}");
        shop.holds("second");
    })
    .await;
}

#[tokio::test]
async fn a_repair_waits_for_a_restore() {
    both(|db| async move {
        let shop = Shop::new(db, &FRAGILE).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        docker(&["exec", &shop.name, "touch", "/tmp/slow"]).unwrap();
        let (cx, host) = (&shop.engine.cx, shop.engine.host(LOCAL_SERVER).await.unwrap());
        let databases = Databases::new(cx.db.clone(), cx.secrets.clone(), host);
        let restore = async {
            assert_eq!(shop.restore(&made.id).await, None);
            Instant::now()
        };
        let repair = async {
            // Until the restore stands still in the middle.
            while docker(&["exec", &shop.name, "test", "-e", "/tmp/slow"]).is_ok() {
                sleep(Duration::from_millis(50)).await;
            }
            // So that it wants a new container.
            shop.settings(json!({ "memory_mb": 700 })).await;
            let done = databases.repair(LOCAL_SERVER).await.unwrap();
            assert_eq!(done.repaired, [shop.service.as_str()]);
            Instant::now()
        };
        let (restored, repaired) = tokio::join!(restore, repair);
        assert!(repaired >= restored, "the repair did not wait");
        shop.holds("first");
    })
    .await;
}

#[tokio::test]
async fn nothing_is_restored_if_the_data_of_now_cannot_be_saved() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        // The backup can be read, but nothing new fits beside it.
        let folder = shop.file(&made).parent().unwrap().to_owned();
        let whole = shop.folder.path().join("places");
        let kept = shop.folder.path().join("kept");
        fs::rename(&folder, &kept).unwrap();
        fs::write(&folder, "a file where the folder should be").unwrap();
        shop.restore(&made.id).await.unwrap();
        shop.holds("second");
        fs::remove_file(&folder).unwrap();
        fs::rename(&kept, whole.join(&shop.name)).unwrap();

        // The container is gone while the job waits.
        let id = made.id.clone();
        docker(&["stop", &shop.name]).unwrap();
        let error = shop.restore(&id).await.unwrap();
        assert!(error.contains("nothing was changed"), "{error}");
        docker(&["start", &shop.name]).unwrap();
        let start = Instant::now();
        while shop.client(shop.sample.read, "").is_err() {
            assert!(start.elapsed() < Duration::from_secs(60), "it does not start again");
            sleep(Duration::from_millis(200)).await;
        }
        shop.holds("second");
    })
    .await;
}

#[tokio::test]
async fn a_crash_during_a_restore_keeps_the_copy_from_before() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        shop.run(RestoreData::new(&made.id, false)).await;
        let before = shop.rows().await.pop().unwrap().id;
        let stop = CancellationToken::new();
        {
            // engine dies as soon as the copy is done.
            let backups = shop.backups();
            let restore = backups.restore(&made.id, Some(&before), None, false, &stop);
            let saved = async {
                while shop.row(&before).await.state != BackupState::Done {
                    sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                _ = restore => {}
                () = saved => {}
            }
        }
        // Whatever the database holds now, the second try must not save it over the copy.
        shop.write("half");
        let copy = shop.row(&before).await;
        assert_eq!(shop.work().await, None);
        shop.holds("first");
        assert_eq!(shop.row(&before).await.checksum, copy.checksum);
        assert_eq!(shop.restore(&before).await, None);
        shop.holds("second");
    })
    .await;
}

#[tokio::test]
async fn a_backup_that_fails_says_why_and_leaves_no_file() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        // The program for copies is broken, and talks about the password.
        let script = format!("#!/bin/sh\necho part\necho 'no luck with {PASSWORD}' >&2\nexit 3\n");
        let path = shop.folder.path().join("pg_dump");
        fs::write(&path, script.replace("p%41s's", "p%41s'\"'\"'s")).unwrap();
        let place = docker(&["exec", &shop.name, "sh", "-c", "command -v pg_dump"]).unwrap();
        let to = format!("{}:{place}", shop.name);
        docker(&["cp", path.to_str().unwrap(), &to]).unwrap();
        docker(&["exec", &shop.name, "chmod", "755", &place]).unwrap();

        let id = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let error = shop.work().await.unwrap();
        assert!(error.contains("no luck with ***"), "{error}");
        let row = shop.row(&id).await;
        assert_eq!((row.state, row.checksum), (BackupState::Failed, None));
        assert_eq!(shop.files(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_backup_that_a_person_stopped_leaves_no_file_and_is_not_made_again() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let more = r#"psql -XqU "$1" -d "$3" -c "CREATE TABLE more AS
            SELECT sha512(i::text::bytea) FROM generate_series(1, 200000) i""#;
        shop.client(more, "").unwrap();
        let id = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        let (backups, stop) = (shop.backups(), CancellationToken::new());
        let stopping = async {
            while shop.files() == 0 {
                sleep(Duration::from_millis(1)).await;
            }
            shop.run(StopBackup { id: id.clone() }).await;
            stop.cancel();
        };
        let (made, ()) = tokio::join!(backups.make(&id, &stop), stopping);
        assert_eq!(made.unwrap_err().public_message(), "It was stopped by a person.");
        assert_eq!(shop.row(&id).await.state, BackupState::Failed);
        assert_eq!(shop.files(), 0);
        let open = r#"psql -XAtU "$1" -d "$3" -c "SELECT count(*) FROM pg_stat_activity
            WHERE application_name = 'pg_dump'""#;
        for _ in 0..50 {
            if shop.client(open, "").unwrap() == "0" {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(shop.client(open, "").unwrap(), "0", "the database is left alone");

        // It was stopped at the last moment, so engine only learns it once all is done.
        let id = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        shop.run(StopBackup { id: id.clone() }).await;
        backups.make(&id, &CancellationToken::new()).await.unwrap_err();
        assert_eq!(shop.row(&id).await.state, BackupState::Failed);
        assert_eq!(shop.files(), 0);
        assert_eq!(shop.work().await, None, "no job is left");
    })
    .await;
}

#[tokio::test]
async fn a_backup_that_was_cut_off_is_made_again_or_deleted() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        // Enough that it can be cut off in the middle.
        let more = r#"psql -XqU "$1" -d "$3" -c "CREATE TABLE more AS
            SELECT sha512(i::text::bytea) FROM generate_series(1, 200000) i""#;
        shop.client(more, "").unwrap();
        let new = || CreateBackup::new(&shop.service, &shop.store);
        let cut_off = async |id: &str| {
            let (backups, stop) = (shop.backups(), CancellationToken::new());
            let half = async {
                while shop.files() == 0 {
                    sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::select! {
                done = backups.make(id, &stop) => panic!("it was too fast: {done:?}"),
                () = half => {}
            }
            assert_eq!(shop.row(id).await.state, BackupState::Running);
            assert_eq!(shop.files(), 1, "half a file");
            let restore = RestoreData::new(id, false);
            run(&shop.engine.cx, &shop.team.owner, restore).await.unwrap_err();
        };

        // The job runs once more.
        let id = shop.run(new()).await.id;
        cut_off(&id).await;
        assert_eq!(shop.work().await, None);
        assert_eq!(shop.row(&id).await.state, BackupState::Done);
        assert_eq!(shop.files(), 1);
        shop.run(DeleteBackup { id }).await;
        assert_eq!(shop.work().await, None);

        // The queue gave up, so nobody makes it any more.
        let id = shop.run(new()).await.id;
        cut_off(&id).await;
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.backups().tidy().await.unwrap();
        assert_eq!(shop.row(&id).await.state, BackupState::Failed);
        assert_eq!(shop.files(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_plan_makes_missed_backups_once_and_keeps_the_wanted_number() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let plan = CreatePlan::new(
            shop.service.clone(),
            shop.store.clone(),
            "0 3 * * *".into(),
            None,
            Some(2),
            None,
        );
        let plan = shop.run(plan).await.id;
        // Podnest was off for two weeks. An ID holds the time when it was made.
        let old = format!("bpl_{}", ulid_before(14));
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        let row = backup_plans::Entity::find_by_id(&plan).one(&*tx).await.unwrap().unwrap();
        backup_plans::Entity::delete_by_id(&plan).exec(&*tx).await.unwrap();
        let mut row = row.into_active_model().reset_all();
        row.id = Set(old.clone());
        row.insert(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        shop.backups().start_due().await.unwrap();
        shop.backups().start_due().await.unwrap();
        assert_eq!(shop.rows().await.len(), 1);
        assert_eq!(shop.work().await, None);
        shop.backups().start_due().await.unwrap();
        let rows = shop.rows().await;
        assert_eq!(rows.len(), 1, "not one for each day");
        assert_eq!((rows[0].state, rows[0].reason), (BackupState::Done, BackupReason::Schedule));
        assert_eq!(rows[0].plan_id.as_ref(), Some(&old));

        // Every further one is due by hand, by making the newest older.
        for days in [3, 2, 1] {
            let newest = shop.rows().await.pop().unwrap();
            let tx = shop.engine.cx.db.begin_write().await.unwrap();
            backups::Entity::delete_by_id(&newest.id).exec(&*tx).await.unwrap();
            let mut older = newest.into_active_model().reset_all();
            older.id = Set(format!("bak_{}", ulid_before(days)));
            older.insert(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            shop.backups().start_due().await.unwrap();
            assert_eq!(shop.work().await, None);
        }
        assert_eq!(shop.rows().await.len(), 2);
        assert_eq!(shop.files(), 2);

        // By day, the one that passed its check stays until the newest does too.
        let edit = PlanEdit { keep_count: Some(0), keep_daily: Some(1), ..Default::default() };
        shop.run(ChangePlan { id: old, edit }).await;
        let rows = shop.rows().await;
        let [older, newest] = &rows[..] else { panic!("{rows:?}") };
        for (row, left) in [(older, 2), (newest, 1)] {
            let tx = shop.engine.cx.db.begin_write().await.unwrap();
            let mut checked = row.clone().into_active_model();
            checked.verified_at = Set(Some(1));
            checked.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            shop.backups().tidy().await.unwrap();
            assert_eq!(shop.work().await, None);
            assert_eq!(shop.files(), left);
        }
        let left: Vec<_> = shop.rows().await.into_iter().map(|row| row.id).collect();
        assert_eq!(left, std::slice::from_ref(&newest.id));
    })
    .await;
}

/// Only a time that passes after the change counts. An app would go offline in the middle of the day.
#[tokio::test]
async fn a_changed_plan_waits_for_its_next_time() {
    const HOUR: i64 = 60 * 60 * 1000;
    both(|db| async move {
        let shop = Shop::new(db, &REDIS).await;
        let (clock, cx) = (&shop.team.clock, &shop.engine.cx);
        let (service, store) = (shop.service.clone(), shop.store.clone());
        let plan = CreatePlan::new(service, store, "0 3 * * *".into(), None, None, None);
        let plan = shop.run(plan).await.id;
        let first = Schedule::parse("0 3 * * *", "UTC").unwrap().after(clock.now_ms()).unwrap();
        let day = |day: i64, hour: i64| {
            let to = first + (day * 24 + hour - 3) * HOUR;
            clock.advance(Duration::from_millis((to - clock.now_ms()).try_into().unwrap()));
        };
        let change = async |edit| {
            let change = ChangePlan { id: plan.clone(), edit };
            event_of(run(cx, &shop.team.owner, change).await.unwrap())
        };
        // Ends what was started, as if it was made now.
        let started = async || {
            shop.backups().start_due().await.unwrap();
            let open = shop.rows().await.into_iter().filter(|row| row.state == BackupState::Queued);
            let open: Vec<_> = open.collect();
            let tx = cx.db.begin_write().await.unwrap();
            jobs::Entity::delete_many().exec(&*tx).await.unwrap();
            for row in &open {
                backups::Entity::delete_by_id(&row.id).exec(&*tx).await.unwrap();
                let mut row = row.clone().into_active_model().reset_all();
                row.id = Set(format!("bak_{}", ulid_at(clock.now_ms())));
                row.state = Set(BackupState::Done);
                row.insert(&*tx).await.unwrap();
            }
            tx.commit().await.unwrap();
            open.len()
        };

        day(0, 3);
        assert_eq!(started().await, 1);
        day(0, 10);
        let edit = PlanEdit { schedule: Some("0 4 * * *".into()), ..Default::default() };
        let changed = change(edit).await;
        assert_eq!(started().await, 0, "04:00 was over before the change");
        day(1, 4);
        assert_eq!(started().await, 1);

        // Back to 03:00 by Undo, and then to a zone where it is 03:00 a little before now.
        day(1, 10);
        undo(cx, &shop.team.owner, &changed).await.unwrap();
        assert_eq!(started().await, 0);
        day(2, 2);
        change(PlanEdit { time_zone: Some("Europe/Helsinki".into()), ..Default::default() }).await;
        assert_eq!(started().await, 0);
        change(PlanEdit { time_zone: Some("UTC".into()), ..Default::default() }).await;
        day(2, 3);
        assert_eq!(started().await, 1);

        // Off for two weeks.
        change(PlanEdit { enabled: Some(false), ..Default::default() }).await;
        day(16, 10);
        assert_eq!(started().await, 0);
        change(PlanEdit { enabled: Some(true), ..Default::default() }).await;
        assert_eq!(started().await, 0);

        // Deleted, and brought back after its time.
        let deleted = run(cx, &shop.team.owner, DeletePlan { id: plan.clone() }).await.unwrap();
        day(17, 10);
        undo(cx, &shop.team.owner, &event_of(deleted)).await.unwrap();
        assert_eq!(started().await, 0);

        // A time that Podnest missed still counts, also if something else was changed since.
        day(18, 10);
        change(PlanEdit { keep_count: Some(5), ..Default::default() }).await;
        assert_eq!(started().await, 1);
        assert_eq!(started().await, 0);
    })
    .await;
}

/// The next planned time can be a week away.
#[tokio::test]
async fn a_failed_planned_backup_is_tried_again() {
    const MINUTE: i64 = 60 * 1000;
    both(|db| async move {
        let shop = Shop::new(db, &REDIS).await;
        let (clock, cx) = (&shop.team.clock, &shop.engine.cx);
        let (service, store) = (shop.service.clone(), shop.store.clone());
        let plan = CreatePlan::new(service, store, "0 3 * * 0".into(), None, None, None);
        let plan = shop.run(plan).await.id;
        let first = Schedule::parse("0 3 * * 0", "UTC").unwrap().after(clock.now_ms()).unwrap();
        let week = 7 * 24 * 60 * MINUTE;
        // Starts what is due so many minutes after this time, and says how it ended.
        let at = async |minutes: i64| {
            let now = first + minutes * MINUTE;
            clock.advance(Duration::from_millis((now - clock.now_ms()).try_into().unwrap()));
            shop.backups().start_due().await.unwrap();
            let rows = shop.rows().await;
            let row = rows.into_iter().find(|row| row.state == BackupState::Queued)?;
            // New IDs have the real time.
            let id = format!("bak_{}", ulid_at(now));
            let tx = cx.db.begin_write().await.unwrap();
            let all = jobs::Entity::find().all(&*tx).await.unwrap();
            for job in all.into_iter().filter(|job| job.payload.0["backup_id"] == *row.id) {
                jobs::Entity::delete_by_id(&job.id).exec(&*tx).await.unwrap();
                let mut job = job.into_active_model().reset_all();
                job.id = Set(format!("job_{}", ulid_at(now + 1)));
                job.payload = Set(Json(json!({ "handler": "backups.make", "backup_id": id })));
                job.insert(&*tx).await.unwrap();
            }
            backups::Entity::delete_by_id(&row.id).exec(&*tx).await.unwrap();
            let mut row = row.into_active_model().reset_all();
            row.id = Set(id.clone());
            row.insert(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            shop.work_on(&[JobKind::Backup]).await;
            Some(shop.row(&id).await.state)
        };
        let failed = Some(BackupState::Failed);
        let places = shop.folder.path().join("places");
        let away = places.with_extension("away");
        fs::rename(&places, &away).unwrap();

        assert_eq!(at(0).await, failed);
        assert_eq!(at(9).await, None);
        assert_eq!(at(10).await, failed);
        assert_eq!(at(69).await, None);
        assert_eq!(at(70).await, failed);
        assert_eq!(at(309).await, None);
        assert_eq!(at(310).await, failed);
        assert_eq!(at(3000).await, None, "then only at its next time");

        let week = week / MINUTE;
        assert_eq!(at(week).await, failed);
        fs::rename(&away, &places).unwrap();
        assert_eq!(at(week + 10).await, Some(BackupState::Done));
        assert_eq!(at(week + 3000).await, None);

        // Somebody who canceled it, or changed the plan, does not want it now.
        fs::rename(&places, &away).unwrap();
        assert_eq!(at(2 * week).await, failed);
        let state = async |state| {
            let tx = cx.db.begin_write().await.unwrap();
            let job = jobs::Entity::find()
                .filter(jobs::Column::Kind.eq(JobKind::Backup))
                .order_by_desc(jobs::Column::Id);
            let mut job = job.one(&*tx).await.unwrap().unwrap().into_active_model();
            job.state = Set(state);
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        state(JobState::Canceled).await;
        assert_eq!(at(2 * week + 10).await, None);
        state(JobState::Failed).await;
        let edit = PlanEdit { time_zone: Some("Europe/Berlin".into()), ..Default::default() };
        shop.run(ChangePlan { id: plan, edit }).await;
        assert_eq!(at(2 * week + 11).await, None);
    })
    .await;
}

fn event_of<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// The part of an ID after the prefix, as if it was made some days ago.
fn ulid_before(days: i64) -> String {
    ulid_at(created_at_ms(&new_id("x")).unwrap() - days * 24 * 60 * 60 * 1000)
}

fn ulid_at(at: i64) -> String {
    const LETTERS: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let new = new_id("x");
    let time: String =
        (0..10).rev().map(|i| LETTERS[(at >> (5 * i)) as usize & 31] as char).collect();
    format!("{time}{}", &new["x_".len() + 10..])
}

#[tokio::test]
async fn a_deleted_backup_takes_its_file_with_it() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let [first, second] = [shop.backup().await, shop.backup().await];
        assert_eq!(shop.files(), 2);
        shop.run(DeleteBackup { id: first.id.clone() }).await;
        assert_eq!(shop.work().await, None);
        assert_eq!(shop.files(), 1);
        assert_eq!(shop.rows().await.iter().map(|row| &row.id).collect::<Vec<_>>(), [&second.id]);
        let jobs = jobs::Entity::find().all(shop.engine.cx.db.read()).await.unwrap();
        assert!(jobs.iter().all(|job| job.state == JobState::Done), "{jobs:?}");
        assert!(!format!("{jobs:?}").contains(&json!(PASSWORD).to_string()));
    })
    .await;
}

#[tokio::test]
async fn a_failed_restore_does_not_cost_the_last_good_backup() {
    both(|db| async move {
        let shop = Shop::new(db, &FRAGILE).await;
        shop.write("good");
        let made = shop.backup().await;
        // Too old by its plan, and kept only because it is the last one.
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        let mut row = shop.row(&made.id).await.into_active_model();
        row.expires_at = Set(Some(1));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.backups().tidy().await.unwrap();
        assert_eq!(shop.work().await, None);
        assert!(shop.rows().await.iter().any(|row| row.id == made.id), "kept so far");

        shop.write("wrecked");
        docker(&["exec", &shop.name, "touch", "/tmp/break"]).unwrap();
        shop.restore(&made.id).await.unwrap();
        shop.backups().tidy().await.unwrap();
        shop.work().await;
        assert!(shop.rows().await.iter().any(|row| row.id == made.id), "the good one is gone");
    })
    .await;
}

#[tokio::test]
async fn a_second_try_that_cannot_start_puts_the_data_back() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.write("second");
        shop.run(RestoreData::new(&made.id, false)).await;
        let before = shop.rows().await.pop().unwrap().id;
        // First try: the copy is made, then engine dies while the data is loaded.
        shop.backups().make(&before, &CancellationToken::new()).await.unwrap();
        shop.write("half");
        // Second try: the backup cannot be read any more.
        fs::remove_file(shop.file(&made)).unwrap();
        let error = shop.work().await.unwrap();
        assert!(error.contains("has its data from right before again"), "{error}");
        shop.holds("second");
    })
    .await;
}

#[tokio::test]
async fn a_restore_that_was_given_up_says_what_to_do() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.run(RestoreData::new(&made.id, false)).await;
        let cx = &shop.engine.cx;
        for _ in 0..2 {
            // engine takes the job and dies.
            let worker = &shop.engine.worker;
            let kind = JobKind::Restore;
            queue::claim(&cx.db, &*cx.clock, worker, LOCAL_SERVER, kind, 1).await.unwrap().unwrap();
            shop.team.clock.advance(Duration::from_secs(60));
            queue::recover(&cx.db, &*cx.clock, LOCAL_SERVER).await.unwrap();
        }
        for _ in 0..2 {
            shop.backups().tidy().await.unwrap();
        }
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        let error = jobs.into_iter().find(|job| job.kind == JobKind::Restore).unwrap().error;
        let error = error.unwrap();
        assert_eq!(error.matches("may hold only a part of the data").count(), 1, "{error}");
        assert!(error.ends_with("so restore that one."), "{error}");
    })
    .await;
}

/// The database is gone for good, and its backup goes into a new one with another user, password and
/// name.
async fn goes_into_another(db: Db, sample: &'static Sample) {
    println!("engine: {}", sample.engine);
    let mut shop = Shop::new(db, sample).await;
    shop.write("first");
    let made = shop.backup().await;
    let new = NewDatabase {
        environment_id: shop.environment.clone(),
        server_id: LOCAL_SERVER.into(),
        name: new_id("new").replace('_', "-"),
        engine: sample.engine.into(),
        username: Some("somebody_else".into()),
        // ClickHouse can only restore under the name that is in the backup.
        database_name: (sample.engine != "clickhouse").then(|| "elsewhere".into()),
        password: Some(Secret::from("another-password")),
        ..Default::default()
    };
    let other = shop.run(CreateDatabase::new(new).unwrap()).await.id;
    let cx = shop.engine.cx.clone();
    let tx = cx.db.begin_write().await.unwrap();
    jobs::Entity::delete_many().exec(&*tx).await.unwrap();
    let row = backups::Entity::find_by_id(&made.id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.service_id = Set(None);
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &shop.engine.config));
    let mut databases = Databases::new(cx.db.clone(), cx.secrets.clone(), host);
    databases.patience = Duration::from_secs(120);
    databases.apply(&other).await.unwrap();
    let open = databases.open(&other).await.unwrap();
    let old = std::mem::replace(&mut shop.name, open.spec.name.clone());
    shop.login = [open.spec.username.clone(), open.spec.database.clone()];
    shop.url = open.engine.url(&open.spec).expose().to_owned();
    shop.password = "another-password";
    shop.write("second");

    let restore = || RestoreData::new(&made.id, false).into_service(Some(other.clone()));
    shop.run(restore()).await;
    assert_eq!(shop.work().await, None);
    shop.holds("first");
    shop.write("third");
    shop.holds("third");
    let trial = format!("name=check-{}", made.id);
    for list in [&["ps", "-aq"][..], &["volume", "ls", "-q"]] {
        let left = docker(&[list, &["--filter", &trial]].concat()).unwrap();
        assert_eq!(left, "", "the trial is removed");
    }

    // One that does not fit changes nothing, and nothing is copied for it.
    fs::write(shop.file(&made), fs::read(shop.file(&made)).unwrap().split_off(1)).unwrap();
    let count = shop.rows().await.len();
    shop.run(restore()).await;
    let error = shop.work().await.unwrap();
    assert!(error.contains("does not fit.") && error.contains("nothing was changed"), "{error}");
    shop.holds("third");
    let rows = shop.rows().await;
    assert_eq!(rows.len(), count + 1);
    assert_eq!(rows.last().unwrap().state, BackupState::Queued, "it is tidied later");
    assert_ne!(old, shop.name);
}

macro_rules! into_another {
    ($($(#[$note:meta])* $test:ident: $sample:expr,)*) => {$(
        $(#[$note])*
        #[tokio::test]
        async fn $test() {
            const SAMPLE: &Sample = &$sample;
            // What differs here is the engine. The rows are tested on both databases in the actions.
            let folder = tempfile::tempdir().unwrap();
            let url = format!("sqlite://{}/podnest.db", folder.path().display());
            let db = Db::connect(&url).await.unwrap();
            goes_into_another(db, SAMPLE).await;
        }
    )*};
}

into_another! {
    postgres_goes_into_another: POSTGRES,
    mysql_goes_into_another: MYSQL,
    mariadb_goes_into_another: MARIADB,
    clickhouse_goes_into_another: CLICKHOUSE,
    redis_goes_into_another: REDIS,
    mongodb_goes_into_another: MONGODB,
    sqlite_goes_into_another: SQLITE,
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    libsql_goes_into_another: LIBSQL,
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    dragonfly_goes_into_another: Sample { engine: "dragonfly", ..REDIS },
}

/// Such as to hide names before a preview gets the data.
#[tokio::test]
async fn a_copy_can_be_changed_without_touching_the_real_one() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let id = shop.run(CreateBackup::new(&shop.service, &shop.store)).await.id;
        assert_eq!(shop.work().await, None);
        let (trial, stop) = (new_id("trial"), CancellationToken::new());
        let left = |what: &[&str]| {
            let name = format!("name=check-{trial}");
            docker(&[what, &["-q", "--filter", &name]].concat()).unwrap()
        };
        let backups = shop.backups();
        let dump = backups.on_a_copy(&id, &trial, &stop, |copy| async move {
            let spec = &copy.database.spec;
            let networks = ["inspect", "-f", "{{.HostConfig.NetworkMode}}", &spec.name];
            assert_eq!(docker(&networks).unwrap(), "none");
            let sql = "CREATE TABLE hidden (v text)";
            let change = ["psql", "-XqU", &spec.username, "-d", &spec.database, "-c", sql];
            let done = copy.host.exec(&spec.name, &change.map(String::from)).await?;
            assert_eq!(done.exit_code, 0);
            let mut dump = Vec::new();
            copy.dump().await?.read_to_end(&mut dump).await?;
            Ok(dump)
        });
        assert!(!dump.await.unwrap().is_empty());
        assert_eq!((left(&["ps", "-a"]), left(&["volume", "ls"])), (String::new(), String::new()));
        shop.holds("first");

        let wrong = |_| async { Err::<(), _>(Error::conflict("Not hidden.")) };
        let error = shop.backups().on_a_copy(&id, &trial, &stop, wrong).await.unwrap_err();
        assert_eq!(error.public_message(), "Not hidden.");
        assert_eq!((left(&["ps", "-a"]), left(&["volume", "ls"])), (String::new(), String::new()));
    })
    .await;
}
