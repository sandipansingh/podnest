//! Databases with a real Docker. Everything a test makes is removed when it ends.

use std::{path::Path, process::Command, sync::Arc, time::Duration};

use futures_util::StreamExt;
use podnest_actions::areas::databases::{self as area, Misplaced, new_tls, password_place};
use podnest_core::{
    Config, ContainerCommand, ContainerSpec, Error, Result as Answer, Secret, SecretBox,
    SystemClock, new_id,
};
use podnest_db::{
    Db,
    entities::{
        certificates, databases, environments, jobs, notification_targets, projects, servers,
        services, teams, volumes,
    },
    kinds::{EnvironmentKind, ServerKind, ServiceKind, VolumeKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
    values::Json,
};
use podnest_engine::{
    databases::Databases,
    host::{ENVIRONMENT, Host, LocalHost},
    monitoring::Hosts,
    server_safety::Shell,
    servers::{Login, SshHost, first_contact},
};
use podnest_integrations::{
    Label, Provider,
    databases::{DatabaseEngine, DbSpec, Tls},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UnixListener, UnixStream},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

const FIRST: &str = "p%41s's\"$w/@:#?";
const SECOND: &str = "n'e\"w\\ $1";

fn docker(args: &[&str]) -> Result<String, String> {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
    if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
}

/// What a test writes, and what must still be there later. `$1` is the address apps get.
struct Sample {
    engine: &'static str,
    version: &'static str,
    /// Has the engine's own client.
    image: &'static str,
    write: &'static str,
    read: &'static str,
    /// A setting of its program that is not usual, its value, and how to see it.
    option: Option<(&'static str, &'static str, &'static str)>,
}

const POSTGRES: Sample = Sample {
    engine: "postgres",
    version: "17-alpine",
    image: "postgres:17-alpine",
    write: r#"psql -XqAt "$1" -c "CREATE TABLE t (v text); INSERT INTO t VALUES ('kept')""#,
    read: r#"psql -XqAt "$1" -c "SELECT v FROM t""#,
    option: Some(("work_mem", "7MB", r#"psql -XqAt "$1" -c "SHOW work_mem""#)),
};

/// Redis and its relatives.
const REDIS: Sample = Sample {
    engine: "redis",
    version: "8",
    image: "redis:8",
    write: r#"[ "$(redis-cli --no-auth-warning -u "$1" set k kept)" = OK ]"#,
    read: r#"v=$(redis-cli --no-auth-warning -u "$1" get k); [ "$v" = kept ] && echo "$v""#,
    option: Some((
        "maxmemory-policy",
        "allkeys-lfu",
        r#"redis-cli --no-auth-warning -u "$1" config get maxmemory-policy | tail -n 1"#,
    )),
};

const CLICKHOUSE: Sample = Sample {
    engine: "clickhouse",
    version: "26.8",
    image: "clickhouse:26.8",
    write: r#"
        ask() { wget -qO- --post-data "$2" "${1%/*}/?database=${1##*/}"; }
        ask "$1" "CREATE TABLE t (v String) ENGINE = MergeTree ORDER BY v"
        ask "$1" "INSERT INTO t VALUES ('kept')""#,
    read: r#"wget -qO- --post-data "SELECT v FROM t" "${1%/*}/?database=${1##*/}""#,
    option: Some((
        "profiles.default.max_threads",
        "3",
        r#"wget -qO- --post-data "SELECT getSetting('max_threads')" "${1%/*}/""#,
    )),
};

/// The client takes no address, so this takes it apart.
macro_rules! mysql {
    ($client:literal, $sql:literal) => {
        concat!(
            r#"exec bash -c "$(cat <<'END'
rest=${1#mysql://}; name=${rest%%:*}; rest=${rest#*:}
password=${rest%@*}; rest=${rest##*@}
export MYSQL_PWD="$(printf %b "${password//%/\\x}")"
exec "#,
            $client,
            r#" -N -u "$name" -h "${rest%%:*}" "${rest##*/}" -e ""#,
            $sql,
            "\"\nEND\n)\" client \"$1\""
        )
    };
}

const MYSQL: Sample = Sample {
    engine: "mysql",
    version: "8.4",
    image: "mysql:8.4",
    write: mysql!("mysql", "CREATE TABLE t (v text); INSERT INTO t VALUES ('kept')"),
    read: mysql!("mysql", "SELECT v FROM t"),
    option: Some(("max_connections", "77", mysql!("mysql", "SELECT @@max_connections"))),
};

const MARIADB: Sample = Sample {
    engine: "mariadb",
    version: "11.8",
    image: "mariadb:11.8",
    write: mysql!("mariadb", "CREATE TABLE t (v text); INSERT INTO t VALUES ('kept')"),
    read: mysql!("mariadb", "SELECT v FROM t"),
    option: Some(("max_connections", "77", mysql!("mariadb", "SELECT @@max_connections"))),
};

const MONGODB: Sample = Sample {
    engine: "mongodb",
    version: "8.0",
    image: "mongo:8.0",
    write: r#"mongosh --quiet "$1" --eval 'db.t.insertOne({ v: "kept" })'"#,
    read: r#"mongosh --quiet "$1" --eval 'print(db.t.findOne().v)'"#,
    option: Some((
        "setParameter.cursorTimeoutMillis",
        "77000",
        r#"mongosh --quiet "$1" --eval 'print(db.adminCommand(
            { getParameter: 1, cursorTimeoutMillis: 1 }).cursorTimeoutMillis.toString())'"#,
    )),
};

/// Its image has no client, but it has Perl.
macro_rules! libsql {
    ($sql:literal, $wanted:literal) => {
        concat!(
            r#"rest=${1#http://}; exec perl -MIO::Socket::INET -e '
my ($to, $token, $sql, $wanted) = @ARGV;
my $body = "{\"requests\":[{\"type\":\"execute\",\"stmt\":{\"sql\":\"$sql\"}},{\"type\":\"close\"}]}";
my $server = IO::Socket::INET->new(PeerAddr => $to) or die "no answer";
print $server "POST /v2/pipeline HTTP/1.0\r\nHost: db\r\nAuthorization: Bearer $token\r\n",
    "Content-Type: application/json\r\nContent-Length: ", length($body), "\r\n\r\n", $body;
my $answer = join "", <$server>;
die $answer if $answer !~ m{^HTTP/\S+ 200 } || $answer =~ /"type":"error"/;
die $answer if index($answer, $wanted) < 0;
print $wanted;
' "${rest%%/*}" "${1#*authToken=}" ""#,
            $sql,
            "\" \"",
            $wanted,
            "\""
        )
    };
}

const LIBSQL: Sample = Sample {
    engine: "libsql",
    version: "v0.24.33",
    image: "ghcr.io/tursodatabase/libsql-server:v0.24.33",
    write: concat!(
        "set -e\n(",
        libsql!("CREATE TABLE t (v text)", ""),
        ")\n(",
        libsql!("INSERT INTO t SELECT (1 + 1) || char(107,101,112,116)", ""),
        ")"
    ),
    read: libsql!("SELECT substr(v, 2) FROM t", "kept"),
    option: None,
};

const DRAGONFLY: Option<(&str, &str, &str)> = Some((
    "maxclients",
    "77",
    r#"redis-cli --no-auth-warning -u "$1" config get maxclients | tail -n 1"#,
));

/// PostgreSQL that asks for its password everywhere, as other databases do.
const STRICT: Sample = Sample { engine: "strict", ..POSTGRES };

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "strict",
        name: "Strict",
        label: Label::Experimental,
        fields: &[],
        open: |_| Ok(Box::new(Strict(podnest_integrations::open("postgres", Default::default())?))),
    }
}

struct Strict(Box<dyn DatabaseEngine>);

impl Strict {
    fn query(db: &DbSpec, sql: &str) -> ContainerCommand {
        let script = r#"printf '%s' "$SQL" | psql -Xq -h "$(hostname -i)" -U "$1" -d "$2""#;
        ContainerCommand::new(["sh", "-c", script, "query", &db.username, &db.database])
            .env("PGPASSWORD", db.password.clone())
            .env("SQL", sql)
    }
}

impl DatabaseEngine for Strict {
    fn versions(&self) -> &'static [&'static str] {
        self.0.versions()
    }
    fn port(&self) -> u16 {
        self.0.port()
    }
    fn supports_tls(&self) -> bool {
        self.0.supports_tls()
    }
    fn container(&self, db: &DbSpec) -> podnest_core::Result<ContainerSpec> {
        self.0.container(db)
    }
    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        Self::query(db, "SELECT 1")
    }
    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        self.0.dump(db)
    }
    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        self.0.restore(db)
    }
    fn check(&self, db: &DbSpec) -> ContainerCommand {
        self.0.check(db)
    }
    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        Self::query(db, self.0.set_password(db, new).env["PODNEST_SQL"].expose())
    }
    fn url(&self, db: &DbSpec) -> Secret {
        self.0.url(db)
    }
}

/// One database of a team, as the actions save it. Dropping it removes everything from Docker.
struct Shop {
    db: Db,
    secrets: Arc<SecretBox>,
    host: Arc<LocalHost>,
    databases: Databases,
    environment: String,
    server: String,
    service: String,
    database: String,
    volume: String,
    name: String,
    sample: &'static Sample,
}

impl Shop {
    async fn new(db: Db, sample: &'static Sample) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let secrets = Arc::new(SecretBox::load_or_create(&folder.path().join("key")).unwrap());
        let config = Config {
            data_dir: "/srv/podnest-test/data".into(),
            database_url: String::new(),
            web_addr: "127.0.0.1:0".parse().unwrap(),
            engine_socket: "/srv/podnest-test/engine.sock".into(),
            caddy_socket: "/srv/podnest-test/caddy.sock".into(),
            ..Config::default()
        };
        let host = Arc::new(LocalHost::new(Path::new("/var/run/docker.sock").into(), &config));
        let [team, server, project, environment, service, database, volume] =
            ["team", "srv", "prj", "env", "svc", "db", "vol"].map(new_id);
        let name = format!("shop-{}", &service[service.len() - 10..]);
        let tx = db.begin_write().await.unwrap();
        macro_rules! insert {
            ($table:ident { $($field:ident: $value:expr),* $(,)? }) => {
                $table::Entity::insert($table::ActiveModel {
                    $($field: Set($value),)*
                    ..Default::default()
                })
                .exec_without_returning(&*tx)
                .await
                .unwrap()
            };
        }
        insert!(teams { id: team.clone(), name: "Team".into(), slug: new_id("team") });
        insert!(servers {
            id: server.clone(),
            name: "This server".into(),
            kind: ServerKind::Local,
            roles: Json(json!(["run"])),
            builds_at_once: 1,
            build_memory_mb: None,
            build_minutes: None,
            status: "ok".into(),
        });
        insert!(projects {
            id: project.clone(),
            team_id: team,
            name: "Shop".into(),
            slug: "shop".into(),
        });
        insert!(environments {
            id: environment.clone(),
            project_id: project,
            name: "production".into(),
            kind: EnvironmentKind::Production,
            locked: false,
        });
        insert!(services {
            id: service.clone(),
            environment_id: environment.clone(),
            server_id: server.clone(),
            kind: ServiceKind::Database,
            name: "Shop DB".into(),
            slug: name.clone(),
            settings: Json(json!({ "memory_mb": 512 })),
        });
        let sealed = secrets.seal(FIRST.as_bytes(), &password_place(&database)).unwrap();
        insert!(databases {
            id: database.clone(),
            service_id: service.clone(),
            engine: sample.engine.into(),
            version: sample.version.into(),
            username: Some("shop".into()),
            password_sealed: Some(sealed.into()),
            database_name: Some("shop".into()),
            tls: false,
        });
        insert!(volumes {
            id: volume.clone(),
            service_id: service.clone(),
            name: "data".into(),
            mount_path: String::new(),
            kind: VolumeKind::Volume,
        });
        tx.commit().await.unwrap();
        let databases = {
            let mut databases = Databases::new(db.clone(), secrets.clone(), host.clone());
            databases.patience = Duration::from_secs(40);
            databases
        };
        Self {
            db,
            secrets,
            host,
            databases,
            environment,
            server,
            service,
            database,
            volume,
            name,
            sample,
        }
    }

    /// A chat of its team that hears about backups.
    async fn wants_messages(&self) {
        let id = new_id("ntt");
        let sealed = self.secrets.seal(b"{}", &format!("notification_targets:{id}")).unwrap();
        let tx = self.db.begin_write().await.unwrap();
        let environment =
            environments::Entity::find_by_id(&self.environment).one(&*tx).await.unwrap().unwrap();
        let project = projects::Entity::find_by_id(&environment.project_id);
        notification_targets::ActiveModel {
            id: Set(id),
            team_id: Set(project.one(&*tx).await.unwrap().unwrap().team_id),
            provider: Set("webhook".into()),
            name: Set("Chat".into()),
            settings_sealed: Set(sealed.into()),
            events: Set(Json(json!(["backup.*"]))),
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn apply(&self) -> podnest_core::Result<()> {
        self.databases.apply(&self.service).await
    }

    async fn row(&self) -> databases::Model {
        databases::Entity::find_by_id(&self.database).one(self.db.read()).await.unwrap().unwrap()
    }

    async fn change_service(&self, change: impl FnOnce(&mut services::ActiveModel)) {
        let tx = self.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&self.service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        change(&mut row);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn version(&self, version: &str) {
        let tx = self.db.begin_write().await.unwrap();
        let mut row = self.row().await.into_active_model();
        row.version = Set(version.into());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn settings(&self, settings: Value) {
        self.change_service(|row| row.settings = Set(Json(settings))).await;
    }

    async fn ask_for_password(&self, password: &str) {
        let place = password_place(&self.database);
        let sealed = self.secrets.seal(password.as_bytes(), &place).unwrap();
        let tx = self.db.begin_write().await.unwrap();
        let mut row = self.row().await.into_active_model();
        row.next_password_sealed = Set(Some(sealed.into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// As the action `databases.set_public_access` saves it. Returns the certificate.
    async fn open_to_internet(&self, port: u16, tls: bool) -> String {
        let names = vec![self.name.clone(), "127.0.0.1".into()];
        let Tls { cert: chain, key } = new_tls(names).unwrap();
        let tx = self.db.begin_write().await.unwrap();
        let mut row = self.row().await.into_active_model();
        row.public_port = Set(Some(port.into()));
        row.tls = Set(tls);
        row.update(&*tx).await.unwrap();
        if tls {
            let id = self.service.replace("svc_", "crt_");
            let place = format!("certificates.key:{id}");
            let sealed = self.secrets.seal(key.expose().as_bytes(), &place).unwrap();
            certificates::Entity::insert(certificates::ActiveModel {
                id: Set(id),
                team_id: Set(teams::Entity::find().one(&*tx).await.unwrap().unwrap().id),
                name: Set(format!("database:{}", self.service)),
                chain: Set(chain.clone()),
                key_sealed: Set(sealed.into()),
                expires_at: Set(0),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        chain[chain.rfind("-----BEGIN").unwrap()..].to_owned()
    }

    /// Runs a script in a neighbour of the database, as an app would, with a password.
    async fn client(&self, script: &str, password: &str) -> Result<String, String> {
        let name = format!("client-{}", self.name);
        if self.host.state(&name).await.unwrap().is_none() {
            let spec = ContainerSpec {
                name: name.clone(),
                image: self.sample.image.into(),
                command: Some(["sleep", "600"].map(String::from).into()),
                environment_id: self.environment.clone(),
                memory_mb: 256,
                ..Default::default()
            };
            // Of another database in some samples, so no test of this one has loaded it.
            self.host.pull_image(self.sample.image).await.unwrap();
            self.host.start(&spec).await.unwrap();
        }
        let mut open = self.databases.open(&self.service).await.unwrap();
        open.spec.password = Secret::from(password);
        let url = open.engine.url(&open.spec);
        let command = ["sh", "-c", script, "client", url.expose()].map(String::from);
        let out = self.host.exec(&name, &command).await.unwrap();
        let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
        if out.exit_code == 0 { Ok(text(&out.out)) } else { Err(text(&out.err)) }
    }

    async fn write(&self, password: &str) {
        self.client(self.sample.write, password).await.unwrap();
    }

    async fn read(&self, password: &str) -> Result<String, String> {
        self.client(self.sample.read, password).await
    }

    async fn container(&self) -> Option<String> {
        self.host.state(&self.name).await.unwrap().filter(|state| state.running).map(|s| s.id)
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        let label = format!("label={ENVIRONMENT}={}", self.environment);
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

/// A person who reads the log must not think that a database was broken.
#[tokio::test]
async fn only_what_was_broken_counts_as_repaired() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        let repair = async || {
            let done = shop.databases.repair(&shop.server).await.unwrap();
            assert!(done.failed.is_empty(), "{done:?}");
            done.repaired
        };
        let save = async |job: NewJob| {
            let tx = shop.db.begin_write().await.unwrap();
            let id = enqueue(&tx, job).await.unwrap();
            tx.commit().await.unwrap();
            id
        };
        // A new one is left to its job, also while that waits for its turn.
        let waiting = save(NewJob {
            kind: JobKind::Update,
            payload: json!({}),
            server_id: shop.server.clone(),
            group_key: Some(shop.service.clone()),
            run_at_ms: 0,
        });
        let waiting = waiting.await;
        assert_eq!(repair().await, [""; 0]);
        assert!(shop.container().await.is_none());
        shop.apply().await.unwrap();

        // One that ran before must not wait for the job.
        docker(&["rm", "-f", &shop.name]).unwrap();
        assert_eq!(repair().await, [""; 0]);
        assert!(shop.container().await.is_some());

        // Nobody asked for anything.
        let tx = shop.db.begin_write().await.unwrap();
        jobs::Entity::delete_by_id(waiting).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        docker(&["rm", "-f", &shop.name]).unwrap();
        assert_eq!(repair().await, [&*shop.service]);
        assert!(shop.container().await.is_some());

        // A look that began just before somebody's change was done finds nothing left to do.
        docker(&["rm", "-f", &shop.name]).unwrap();
        let late = async {
            sleep(Duration::from_millis(20)).await;
            repair().await
        };
        let (applied, repaired) = tokio::join!(shop.apply(), late);
        applied.unwrap();
        assert!(repaired.is_empty(), "{repaired:?}");
    })
    .await;
}

/// No other test uses these images, so this one can remove them first. That a real server has
/// none of the usual images either is tested by the first run of all these tests on a machine.
#[tokio::test]
async fn a_missing_image_is_downloaded() {
    let image = "postgres:16-alpine";
    both(|db| async move {
        docker(&["rmi", image]).ok();
        let shop = Shop::new(db, &POSTGRES).await;
        shop.settings(json!({ "memory_mb": 512, "image": image })).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;

        // The old database runs on when the new image does not exist.
        let first = shop.container().await.unwrap();
        let wrong = "postgres:there-is-no-such-tag";
        shop.settings(json!({ "memory_mb": 512, "image": wrong })).await;
        let error = shop.apply().await.unwrap_err().to_string();
        assert!(error.contains("was not found"), "{error}");
        assert_eq!(shop.container().await.unwrap(), first);
        // The repair does not ask the registry for it every minute, because registries count.
        let repaired = shop.databases.repair(&shop.server).await.unwrap();
        assert!(repaired.failed.is_empty() && repaired.repaired.is_empty(), "{repaired:?}");

        shop.settings(json!({ "memory_mb": 512, "image": image })).await;
        shop.apply().await.unwrap();
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    })
    .await;
}

/// The server can have an image that only another team may download.
#[tokio::test]
async fn an_image_that_is_only_on_the_server_is_not_used() {
    let private = "podnest-test-private-database:17";
    both(|db| async move {
        docker(&["tag", POSTGRES.image, private]).unwrap();
        let shop = Shop::new(db, &POSTGRES).await;
        shop.settings(json!({ "memory_mb": 512, "image": private })).await;
        let error = shop.apply().await.unwrap_err().to_string();
        assert!(error.contains("was not found"), "{error}");
        assert_eq!(shop.container().await, None);
        docker(&["rmi", private]).unwrap();

        // One that everybody may have gets a name that belongs to this database, and only the
        // newest stays.
        let own = async || {
            let service = shop.row().await.service_id;
            shop.host.images(&format!("podnest-app/{service}")).await.unwrap()
        };
        let mut before = Vec::new();
        for image in ["postgres:17-alpine", "postgres:17"] {
            shop.settings(json!({ "memory_mb": 512, "image": image })).await;
            shop.apply().await.unwrap();
            let now = own().await;
            assert!(now.len() == 1 && now != before, "{now:?}");
            before = now;
        }
        shop.settings(json!({ "memory_mb": 512 })).await;
        shop.apply().await.unwrap();
        assert!(own().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn closing_always_closes() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        let port = free_port();
        shop.open_to_internet(port, false).await;
        shop.apply().await.unwrap();
        let wrong = "postgres:there-is-no-such-tag";
        shop.settings(json!({ "memory_mb": 512, "image": wrong })).await;
        shop.apply().await.unwrap_err();
        let reached = async || TcpStream::connect(("127.0.0.1", port)).await.is_ok();
        assert!(reached().await, "a wrong image alone does not stop it");

        let close = async || {
            let tx = shop.db.begin_write().await.unwrap();
            let mut row = shop.row().await.into_active_model();
            row.public_port = Set(None);
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        close().await;
        // engine was killed before it did that, so the repair does it, although it does not try the
        // download again so soon otherwise.
        let repaired = shop.databases.repair(&shop.server).await.unwrap();
        assert_eq!(repaired.failed.len(), 1);
        assert!(!reached().await);

        shop.settings(json!({ "memory_mb": 512 })).await;
        shop.apply().await.unwrap();
        assert!(shop.container().await.is_some() && !reached().await);

        // The same when it only gets TLS.
        shop.open_to_internet(port, false).await;
        shop.apply().await.unwrap();
        assert!(reached().await);
        shop.settings(json!({ "memory_mb": 512, "image": wrong })).await;
        shop.open_to_internet(port, true).await;
        shop.apply().await.unwrap_err();
        assert!(!reached().await);
    })
    .await;
}

#[tokio::test]
async fn closing_also_closes_a_database_that_keeps_crashing() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.open_to_internet(free_port(), false).await;
        shop.apply().await.unwrap();
        let break_it = r#"rm "$PGDATA/global/pg_control"; kill -QUIT 1"#;
        docker(&["exec", &shop.name, "sh", "-c", break_it]).ok();
        let start = Instant::now();
        while shop.host.state(&shop.name).await.unwrap().unwrap().restarts < 2 {
            assert!(start.elapsed() < Duration::from_secs(60), "it does not crash");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        while shop.container().await.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let image = "postgres:there-is-no-such-tag";
        shop.settings(json!({ "memory_mb": 512, "image": image })).await;
        let tx = shop.db.begin_write().await.unwrap();
        let mut row = shop.row().await.into_active_model();
        row.public_port = Set(None);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.apply().await.unwrap_err();
        assert!(shop.host.state(&shop.name).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn a_database_keeps_its_data() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;
        let first = shop.container().await.unwrap();

        // Nothing to do, so nothing is interrupted.
        shop.apply().await.unwrap();
        assert_eq!(shop.container().await.unwrap(), first);

        docker(&["restart", &shop.name]).unwrap();
        shop.apply().await.unwrap();
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

        // New limits need a new container.
        shop.settings(json!({ "memory_mb": 300 })).await;
        shop.apply().await.unwrap();
        assert_ne!(shop.container().await.unwrap(), first);
        let memory = docker(&["inspect", "-f", "{{.HostConfig.Memory}}", &shop.name]).unwrap();
        assert_eq!(memory, (300 * 1024 * 1024).to_string());
        // Apps need it for large queries, and Docker gives 64 MB.
        let shared = docker(&["exec", &shop.name, "df", "-m", "/dev/shm"]).unwrap();
        assert!(shared.contains(" 75 "), "{shared}");
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

        // A person asked for a restart.
        let second = shop.container().await.unwrap();
        shop.settings(json!({ "memory_mb": 300, "restarted_at": 5 })).await;
        shop.apply().await.unwrap();
        assert_ne!(shop.container().await.unwrap(), second);
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    })
    .await;
}

#[tokio::test]
async fn a_password_changes() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;

        shop.ask_for_password(SECOND).await;
        shop.apply().await.unwrap();
        assert_eq!(shop.read(SECOND).await.unwrap(), "kept");
        shop.read(FIRST).await.unwrap_err();
        assert_eq!(shop.row().await.next_password_sealed, None);
        assert_eq!(
            shop.databases.open(&shop.service).await.unwrap().spec.password.expose(),
            SECOND
        );
        // Otherwise a restart would bring the old one back in some databases.
        let env = docker(&["inspect", "-f", "{{json .Config.Env}}", &shop.name]).unwrap();
        assert!(!env.contains("p%41s"));
    })
    .await;
}

#[tokio::test]
async fn an_interrupted_password_change_is_finished() {
    both(async |db| {
        interrupt_password_change(db, false).await;
    })
    .await;
}

#[tokio::test]
async fn it_is_finished_even_if_the_container_is_gone_too() {
    both(async |db| {
        interrupt_password_change(db, true).await;
    })
    .await;
}

async fn interrupt_password_change(db: Db, remove: bool) {
    let shop = Shop::new(db, &STRICT).await;
    shop.apply().await.unwrap();
    shop.write(FIRST).await;
    shop.ask_for_password(SECOND).await;
    // engine was killed after the database had changed it and before that was saved.
    let open = shop.databases.open(&shop.service).await.unwrap();
    let command = open.engine.set_password(&open.spec, &Secret::from(SECOND));
    assert_eq!(shop.host.exec_with(&shop.name, &command).await.unwrap().exit_code, 0);
    shop.read(FIRST).await.unwrap_err();
    if remove {
        docker(&["rm", "-f", &shop.name]).unwrap();
    }

    let repaired = shop.databases.repair(&shop.server).await.unwrap();
    assert!(repaired.failed.is_empty(), "{repaired:?}");
    assert_eq!(shop.read(SECOND).await.unwrap(), "kept");
    assert_eq!(shop.row().await.next_password_sealed, None);
}

#[tokio::test]
async fn a_database_never_starts_on_an_empty_volume() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        docker(&["rm", "-f", &shop.name]).unwrap();
        docker(&["volume", "rm", &shop.volume]).unwrap();

        // Also not at the second try, when Docker has made an empty one.
        for _ in 0..2 {
            let error = shop.apply().await.unwrap_err();
            assert_eq!(error.code(), "conflict");
            assert!(error.public_message().contains("data"), "{error}");
            assert_eq!(shop.container().await, None);
        }
        let left = docker(&["ps", "-aq", "--filter", &format!("volume={}", shop.volume)]).unwrap();
        assert_eq!(left, "");
    })
    .await;
}

#[tokio::test]
async fn a_database_stops_and_leaves() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;

        shop.settings(json!({ "memory_mb": 512, "stopped": true })).await;
        shop.apply().await.unwrap();
        assert_eq!(shop.container().await, None);
        shop.databases.repair(&shop.server).await.unwrap();
        assert_eq!(shop.container().await, None);

        // In the bin it uses nothing, but its data stays.
        shop.settings(json!({ "memory_mb": 512 })).await;
        shop.apply().await.unwrap();
        shop.change_service(|row| row.deleted_at = Set(Some(1))).await;
        shop.databases.repair(&shop.server).await.unwrap();
        assert_eq!(shop.host.state(&shop.name).await.unwrap(), None);

        shop.change_service(|row| row.deleted_at = Set(None)).await;
        shop.databases.repair(&shop.server).await.unwrap();
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    })
    .await;
}

#[tokio::test]
async fn a_missing_database_comes_back() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;
        let first = shop.container().await.unwrap();
        assert!(shop.databases.repair(&shop.server).await.unwrap().repaired.is_empty());
        assert_eq!(shop.container().await.unwrap(), first);

        docker(&["rm", "-f", &shop.name]).unwrap();
        let repaired = shop.databases.repair(&shop.server).await.unwrap().repaired;
        assert_eq!(repaired, [shop.service.as_str()]);
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    })
    .await;
}

#[tokio::test]
async fn a_database_that_does_not_start_says_why() {
    both(|db| async move {
        let mut shop = Shop::new(db, &POSTGRES).await;
        shop.databases.patience = Duration::from_secs(20);
        // The image is there, but the program in it refuses to run without a password.
        let sealed = shop.secrets.seal(b"", &password_place(&shop.database)).unwrap();
        let tx = shop.db.begin_write().await.unwrap();
        let mut row = shop.row().await.into_active_model();
        row.password_sealed = Set(Some(sealed.into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let message = shop.apply().await.unwrap_err().public_message();
        assert!(message.contains("superuser password is not specified"), "{message}");
    })
    .await;
}

#[tokio::test]
async fn an_unknown_service_is_not_found() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        assert_eq!(shop.databases.apply("svc_missing").await.unwrap_err().code(), "not_found");
    })
    .await;
}

/// Knows the server of the database, and no other.
struct OneServer(Arc<LocalHost>);

#[async_trait::async_trait]
impl Hosts for OneServer {
    async fn host(&self, server_id: &str) -> Answer<Arc<dyn Host>> {
        if server_id == "srv_b" { Ok(self.0.clone()) } else { Err(Error::not_found("server")) }
    }
}

/// An open tunnel, or the refusal.
async fn tunnel(socket: &Path, path: &str) -> Result<UnixStream, String> {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let ask = format!(
        "GET {path} HTTP/1.1\r\nHost: engine\r\nConnection: upgrade\r\nUpgrade: tcp\r\n\r\n"
    );
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let mut head = String::from_utf8(head).unwrap();
    if head.starts_with("HTTP/1.1 101 ") {
        return Ok(stream);
    }
    let mut body = [0; 1000];
    let count = stream.read(&mut body).await.unwrap();
    head.push_str(&String::from_utf8_lossy(&body[..count]));
    Err(head)
}

/// What every engine must do, together with Podnest's part: start, answer, keep its data, change
/// its password, and take a tunnel.
fn free_port() -> u16 {
    std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
}

/// Starts TLS with the database and checks its certificate.
fn greet(sample: &Sample, port: u16, ca: &str) {
    let address = format!("127.0.0.1:{port}");
    let mut command = Command::new("openssl");
    command.args(["s_client", "-connect", &address, "-CAfile", ca, "-verify_return_error"]);
    command.args(["-verify_ip", "127.0.0.1"]);
    match sample.engine {
        "postgres" => command.args(["-starttls", "postgres"]),
        "mysql" | "mariadb" => command.args(["-starttls", "mysql"]),
        _ => &mut command,
    };
    let out = command.stdin(std::process::Stdio::null()).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("Verify return code: 0 (ok)"), "{text}{error}");
}

/// Signs in from outside, once through the server's own address and once through 127.0.0.1, which
/// Docker treats differently.
#[tokio::test]
async fn postgres_refuses_plain_connections_from_outside() {
    let own = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    // It sends nothing, and only asks Linux which address it would use.
    own.connect("192.0.2.1:9").unwrap();
    let own = own.local_addr().unwrap().ip().to_string();
    for image in ["postgres:17-alpine", "postgres:17"] {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("podnest.db");
        let db = Db::connect(&format!("sqlite://{}", file.display())).await.unwrap();
        let shop = Shop::new(db, &POSTGRES).await;
        shop.settings(json!({ "memory_mb": 512, "image": image })).await;
        let port = free_port();
        shop.open_to_internet(port, true).await;
        shop.apply().await.unwrap();
        let sign_in = |network: &str, address: &str, mode: &str| {
            let password = format!("PGPASSWORD={FIRST}");
            let url = format!("postgres://shop@{address}:{port}/shop?sslmode={mode}");
            let sql = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
            let run = ["run", "--rm", "--network", network, "-e", &password, POSTGRES.image];
            docker(&[&run[..], &["psql", "-XAt", &url, "-c", sql]].concat())
        };
        for (network, address) in [("host", "127.0.0.1"), ("host", &*own), ("bridge", &*own)] {
            let encrypted = sign_in(network, address, "require");
            assert_eq!(encrypted.unwrap(), "t", "{network} {address}");
            let plain = sign_in(network, address, "disable").unwrap_err();
            assert!(plain.contains("pg_hba.conf"), "{network} {address}: {plain}");
        }
        // Apps inside go on as before.
        shop.write(FIRST).await;
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    }
}

/// A port that is taken must not cost the database its running container.
#[tokio::test]
async fn a_taken_port_leaves_the_database_running() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.apply().await.unwrap();
        shop.write(FIRST).await;
        let first = shop.container().await.unwrap();
        // As a database called "port shop" is named.
        let similar = format!("port-{}", shop.name);
        let managed = "dev.podnest.managed=true";
        let sleep = ["busybox:1.37", "sleep", "300"];
        docker(&[&["run", "-d", "--name", &similar, "--label", managed][..], &sleep].concat())
            .unwrap();
        let other = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = other.local_addr().unwrap().port();
        shop.open_to_internet(port, true).await;
        let error = shop.apply().await.unwrap_err();
        assert!(error.public_message().contains(&port.to_string()), "{error}");
        assert_eq!(shop.container().await.unwrap(), first);
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

        drop(other);
        shop.apply().await.unwrap();
        // The same port again, which its own old container still has.
        shop.settings(json!({ "memory_mb": 300 })).await;
        shop.apply().await.unwrap();
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
        let left = docker(&["ps", "--format", "{{.Names}}", "--filter", "name=^port"]).unwrap();
        docker(&["rm", "-f", &similar]).ok();
        let left: Vec<&str> = left.lines().filter(|name| name.ends_with(&*shop.name)).collect();
        assert_eq!(left, [&similar]);
    })
    .await;
}

/// Sees what others on the server can see of a container: Docker's events, and the arguments of the
/// programs that run in it.
struct Neighbour {
    events: std::process::Child,
    programs: std::thread::JoinHandle<Vec<(String, String)>>,
    stop: CancellationToken,
}

impl Neighbour {
    fn of(container: &str) -> Self {
        let events = Command::new("docker")
            .args(["events", "--filter", &format!("container={container}")])
            .stdout(std::process::Stdio::piped())
            .spawn();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let programs = std::thread::spawn(move || {
            let mut seen = std::collections::BTreeSet::new();
            while !stopped.is_cancelled() {
                for program in std::fs::read_dir("/proc").unwrap().flatten() {
                    let read = |file| std::fs::read(program.path().join(file)).unwrap_or_default();
                    let group = String::from_utf8_lossy(&read("cgroup")).into_owned();
                    if group.contains("docker") {
                        let args = String::from_utf8_lossy(&read("cmdline")).replace('\0', " ");
                        seen.insert((group, args));
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            seen.into_iter().collect()
        });
        Self { events: events.unwrap(), programs, stop }
    }

    /// Everything seen: the events, and the programs of the containers in them.
    fn tell(mut self) -> (String, Vec<String>) {
        self.stop.cancel();
        self.events.kill().unwrap();
        let events = self.events.wait_with_output().unwrap().stdout;
        let events = String::from_utf8(events).unwrap();
        let is_id = |word: &&str| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit());
        let ids: Vec<_> = events.split_whitespace().filter(is_id).collect();
        let mut programs = self.programs.join().unwrap();
        programs.retain(|(group, _)| ids.iter().any(|id| group.contains(id)));
        (events, programs.into_iter().map(|(_, args)| args).collect())
    }
}

async fn whole_life(sample: &'static Sample) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("podnest.db");
    let db = Db::connect(&format!("sqlite://{}", file.display())).await.unwrap();
    let shop = Shop::new(db, sample).await;
    let neighbour = Neighbour::of(&shop.name);
    shop.apply().await.unwrap();
    shop.write(FIRST).await;
    let first = shop.container().await.unwrap();
    // For when the server restarts, and Docker stops it instead of Podnest.
    let grace = docker(&["inspect", "-f", "{{.Config.StopTimeout}}", &shop.name]).unwrap();
    assert_eq!(grace, "60");

    docker(&["restart", &shop.name]).unwrap();
    shop.apply().await.unwrap();
    assert_eq!(shop.container().await.unwrap(), first);
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

    let mut settings = json!({ "memory_mb": 600 });
    if let Some((name, value, _)) = sample.option {
        settings["options"] = json!({ name: value });
    }
    let has_option = async || {
        if let Some((name, value, show)) = sample.option {
            assert_eq!(shop.client(show, FIRST).await.unwrap(), value, "{name}");
        }
    };
    shop.settings(settings).await;
    shop.apply().await.unwrap();
    assert_ne!(shop.container().await.unwrap(), first);
    has_option().await;
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

    shop.ask_for_password(SECOND).await;
    shop.apply().await.unwrap();
    assert_eq!(shop.read(SECOND).await.unwrap(), "kept");
    shop.read(FIRST).await.unwrap_err();
    assert_eq!(shop.row().await.next_password_sealed, None);

    // The password was changed, but engine was killed before it saved that.
    shop.ask_for_password(FIRST).await;
    let open = shop.databases.open(&shop.service).await.unwrap();
    let command = open.engine.set_password(&open.spec, &Secret::from(FIRST));
    assert_eq!(shop.host.exec_with(&shop.name, &command).await.unwrap().exit_code, 0);
    let repaired = shop.databases.repair(&shop.server).await.unwrap();
    assert!(repaired.failed.is_empty(), "{repaired:?}");
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    shop.read(SECOND).await.unwrap_err();

    docker(&["rm", "-f", &shop.name]).unwrap();
    shop.databases.repair(&shop.server).await.unwrap();
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

    // From the internet, with a certificate that the client can check.
    let port = free_port();
    let tls = open.engine.supports_tls();
    let certificate = shop.open_to_internet(port, tls).await;
    shop.apply().await.unwrap();
    TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    if tls {
        let file = folder.path().join("ca.pem");
        std::fs::write(&file, certificate).unwrap();
        greet(sample, port, file.to_str().unwrap());
    }
    // Apps go on as before.
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    has_option().await;

    let open = shop.databases.open(&shop.service).await.unwrap();
    let mut copy = Vec::new();
    let dump = open.engine.dump(&open.spec);
    let mut read = shop.host.exec_stream_with(&shop.name, &dump, None).await.unwrap();
    read.read_to_end(&mut copy).await.unwrap();
    let input: podnest_engine::host::BoxRead = Box::pin(std::io::Cursor::new(copy));
    let restore = open.engine.restore(&open.spec);
    let mut read = shop.host.exec_stream_with(&shop.name, &restore, Some(input)).await.unwrap();
    read.read_to_end(&mut Vec::new()).await.unwrap();
    // Some restart to take the copy, and until then the old one answers.
    let ready = open.engine.ready(&open.spec);
    for _ in 0..300 {
        if shop.host.exec_with(&shop.name, &ready).await.is_ok_and(|out| out.exit_code == 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let check = open.engine.check(&open.spec);
    assert_eq!(shop.host.exec_with(&shop.name, &check).await.unwrap().exit_code, 0);
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

    let (events, programs) = neighbour.tell();
    assert!(events.contains("exec_create"), "{events}");
    assert!(!programs.is_empty());
    let url = url::Url::parse(open.engine.url(&open.spec).expose()).unwrap();
    let token = url.query_pairs().find(|(name, _)| name == "authToken");
    let mut secrets = vec![FIRST.to_owned(), SECOND.to_owned(), SECOND.replace('\'', "''")];
    secrets.extend(token.map(|(_, token)| token.into_owned()));
    for secret in &secrets {
        assert!(!events.contains(secret), "a secret is in Docker's events");
        let shown = programs.iter().find(|args| args.contains(secret));
        assert_eq!(shown, None, "a secret is in the arguments of a program");
    }

    let lines = shop.host.logs(&shop.name, 0, false).await.unwrap();
    let lines: Vec<_> = lines.map(|line| line.unwrap().text).collect().await;
    assert!(!lines.is_empty());
    for secret in &secrets {
        let shown = lines.iter().find(|line| line.contains(secret));
        assert_eq!(shown, None, "a secret is in the database's log");
    }

    let socket = folder.path().join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let routes = podnest_engine::databases::tunnel::routes(
        Arc::new(OneServer(shop.host.clone())),
        Default::default(),
    );
    tokio::spawn(axum::serve(listener, routes).into_future());
    let Shop { service, name, environment, .. } = &shop;
    let port = open.engine.port();
    let path = format!(
        "/servers/srv_b/databases/{service}/tunnel?name={name}&environment_id={environment}&port={port}"
    );
    tunnel(&socket, &path).await.unwrap();
}

/// A setting that the program does not know stops it, and taking it back starts it again.
#[tokio::test]
async fn a_wrong_setting_loses_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("podnest.db");
    let db = Db::connect(&format!("sqlite://{}", file.display())).await.unwrap();
    let shop = Shop::new(db, &POSTGRES).await;
    shop.apply().await.unwrap();
    shop.write(FIRST).await;
    shop.settings(json!({ "options": { "no_such_setting": "1" } })).await;
    shop.apply().await.unwrap_err();
    shop.settings(json!({})).await;
    shop.apply().await.unwrap();
    assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
}

macro_rules! whole_lives {
    ($($(#[$attribute:meta])* $name:ident: $sample:expr),* $(,)?) => {$(
        #[tokio::test]
        $(#[$attribute])*
        async fn $name() {
            whole_life(&$sample).await;
        }
    )*};
}

whole_lives! {
    postgres_18: Sample { version: "18", image: "postgres:18", ..POSTGRES },
    redis: REDIS,
    valkey: Sample { engine: "valkey", version: "8.1", image: "valkey/valkey:8.1", ..REDIS },
    keydb: Sample { engine: "keydb", version: "latest", image: "eqalpha/keydb:latest", ..REDIS },
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    dragonfly: Sample { engine: "dragonfly", version: "v2.2.1", option: DRAGONFLY, ..REDIS },
    clickhouse: CLICKHOUSE,
    mysql: MYSQL,
    mariadb: MARIADB,
    mongodb: MONGODB,
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    libsql: LIBSQL,
}

async fn a_tunnel_reaches(sample: &'static Sample) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("podnest.db");
    let db = Db::connect(&format!("sqlite://{}", file.display())).await.unwrap();
    let shop = Shop::new(db, sample).await;
    shop.apply().await.unwrap();
    let socket = folder.path().join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let stop = CancellationToken::new();
    let routes = podnest_engine::databases::tunnel::routes(
        Arc::new(OneServer(shop.host.clone())),
        stop.clone(),
    );
    tokio::spawn(axum::serve(listener, routes).into_future());
    let path = |environment: &str, port: u16| {
        let Shop { service, name, .. } = &shop;
        format!(
            "/servers/srv_b/databases/{service}/tunnel?name={name}&environment_id={environment}&port={port}"
        )
    };
    let right = path(&shop.environment, 5432);

    // PostgreSQL's own words: "May I use TLS?", "No.", "I am shop.", "Prove it with a password."
    let sign_in = async |stream: &mut UnixStream| {
        stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'N');
        let names = b"user\0shop\0database\0shop\0\0";
        stream.write_u32(8 + names.len() as u32).await.unwrap();
        stream.write_u32(196_608).await.unwrap();
        stream.write_all(names).await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'R');
        stream.read_u32().await.unwrap();
        assert_eq!(stream.read_u32().await.unwrap(), 10, "it must ask for the password");
    };
    let mut first = tunnel(&socket, &right).await.unwrap();
    let mut second = tunnel(&socket, &right).await.unwrap();
    sign_in(&mut second).await;
    sign_in(&mut first).await;

    // Nothing stays behind in the container.
    let helpers = || {
        let all = docker(&["top", &shop.name, "-eo", "pid,args"]).unwrap();
        all.lines().filter(|line| line.contains("/dev/tcp") || line.contains(" nc ")).count()
    };
    assert!(helpers() >= 2);
    drop(first);
    drop(second);
    let start = Instant::now();
    while helpers() > 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "{} are left", helpers());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // PostgreSQL gets the processes that others leave behind. It takes a killed one for a crash of
    // its own, and then ends the connections of every app.
    let log = Command::new("docker").args(["logs", &shop.name]).output().unwrap().stderr;
    let log = String::from_utf8_lossy(&log);
    assert!(!log.contains("terminated by signal"), "{log}");

    let refusal = tunnel(&socket, &path("env_other", 5432)).await.unwrap_err();
    assert!(refusal.contains(" 404 ") && refusal.contains("not_found"), "{refusal}");
    let refusal = tunnel(&socket, &path(&shop.environment, 5433)).await.unwrap_err();
    assert!(refusal.contains(" 409 ") && refusal.contains("does not answer"), "{refusal}");

    let refusal = tunnel(&socket, &right.replace("srv_b", "srv_a")).await.unwrap_err();
    assert!(refusal.contains(" 404 ") && refusal.contains("not_found"), "{refusal}");

    // engine can stop although somebody is connected.
    let mut open = tunnel(&socket, &right).await.unwrap();
    stop.cancel();
    assert_eq!(open.read(&mut [0; 10]).await.unwrap(), 0);
    shop.settings(json!({ "stopped": true })).await;
    shop.apply().await.unwrap();
    let refusal = tunnel(&socket, &right).await.unwrap_err();
    assert!(refusal.contains(" 409 ") && refusal.contains("not running"), "{refusal}");
}

#[tokio::test]
async fn a_tunnel_reaches_the_database_in_a_small_image() {
    a_tunnel_reaches(&POSTGRES).await;
}

#[tokio::test]
async fn a_tunnel_reaches_the_database_in_a_large_image() {
    a_tunnel_reaches(&Sample { version: "17", image: "postgres:17", ..POSTGRES }).await;
}

const VECTOR: &str = "pgvector/pgvector:pg17";

/// PostgreSQL 18 keeps its data in another folder than 17, and Docker makes a volume without a name
/// for the one that Podnest does not know.
#[tokio::test]
async fn an_image_that_would_lose_its_data_does_not_start() {
    both(|db| async move {
        for (version, image, fits) in [
            ("18", VECTOR, false),
            ("17", "pgvector/pgvector:pg18", false),
            ("pg17", VECTOR, true),
            ("17", VECTOR, true),
            ("0.8.1-pg18", "pgvector/pgvector:pg18", true),
        ] {
            let shop = Shop::new(db.clone(), &POSTGRES).await;
            shop.version(version).await;
            shop.settings(json!({ "memory_mb": 512, "image": image })).await;
            let started = shop.apply().await;
            if !fits {
                let error = started.unwrap_err().to_string();
                let number = &image[image.len() - 2..];
                assert!(error.contains(&format!("version {number}")), "{error}");
                assert_eq!(shop.container().await, None, "{version} {image}");
                continue;
            }
            started.unwrap();
            shop.write(FIRST).await;
            shop.settings(json!({ "memory_mb": 600, "image": image })).await;
            shop.apply().await.unwrap();
            assert_eq!(shop.read(FIRST).await.unwrap(), "kept", "{version} {image}");
        }
    })
    .await;
}

/// A database that an older Podnest has started, with its data outside of the volume.
async fn misplaced(db: Db) -> Shop {
    let shop = Shop::new(db, &POSTGRES).await;
    shop.version("18").await;
    shop.settings(json!({ "memory_mb": 512, "image": VECTOR })).await;
    // It is refused, but what it would have started with is known then.
    shop.apply().await.unwrap_err();
    let labels = [
        format!("{ENVIRONMENT}={}", shop.environment),
        "dev.podnest.managed=true".to_owned(),
        format!("dev.podnest.service={}", shop.service),
        "dev.podnest.made-from=before".to_owned(),
    ];
    docker(&["volume", "create", "--label", &labels[0], &shop.volume]).unwrap();
    let volume = format!("{}:/var/lib/postgresql", shop.volume);
    let network = format!("podnest-{}", shop.environment);
    let image = docker(&["images", "-q", &format!("podnest-app/{}", shop.service)]).unwrap();
    let password = format!("POSTGRES_PASSWORD={FIRST}");
    let mut run = vec!["run", "-d", "--name", &shop.name, "--network", &network, "-v", &volume];
    for label in &labels {
        run.extend(["--label", label]);
    }
    run.extend(["-e", "POSTGRES_USER=shop", "-e", "POSTGRES_DB=shop", "-e", &password, &image]);
    docker(&run).unwrap();
    while shop.client("pg_isready -q -d \"$1\"", FIRST).await.is_err() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    shop.write(FIRST).await;
    shop
}

#[tokio::test]
async fn data_outside_of_the_volume_is_never_thrown_away() {
    both(|db| async move {
        let shop = misplaced(db).await;
        let first = shop.container().await.unwrap();

        let with = async |what: &str, password: &str| {
            let error = shop.apply().await.unwrap_err().to_string();
            assert!(error.contains("version 17"), "{what}: {error}");
            assert_eq!(shop.container().await.as_ref(), Some(&first), "{what}");
            assert_eq!(shop.read(password).await.unwrap(), "kept", "{what}");
        };
        let refused = async |what: &str| with(what, FIRST).await;
        shop.settings(json!({ "memory_mb": 600, "image": VECTOR })).await;
        refused("another limit").await;
        // The right version alone would mount the empty volume in the place of the data.
        shop.version("17").await;
        refused("another version").await;
        docker(&["stop", "-t", "30", &shop.name]).unwrap();
        refused("a stopped one, so that it can be backed up").await;

        // The bin keeps it for some days.
        shop.change_service(|row| row.deleted_at = Set(Some(1))).await;
        shop.apply().await.unwrap();
        assert_eq!(shop.container().await, None);
        let repaired = shop.databases.repair(&shop.server).await.unwrap();
        assert!(repaired.repaired.is_empty() && repaired.failed.is_empty(), "{repaired:?}");
        shop.change_service(|row| row.deleted_at = Set(None)).await;
        refused("back from the bin").await;
        shop.settings(json!({ "memory_mb": 600 })).await;
        refused("the usual image").await;
        shop.ask_for_password(SECOND).await;
        shop.apply().await.unwrap_err();
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");
    })
    .await;
}

/// Changes the firewall of the machine that runs it, and takes that back at the end. With the file of
/// a key in `PODNEST_TEST_OWN_SSH` that lets `root` in on port 22, it goes there over SSH, as on
/// another server. IPv6 is only looked at where Linux has it.
#[tokio::test]
#[ignore = "needs containers with full rights"]
async fn only_some_addresses_reach_a_database_from_outside() {
    let own = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    own.connect("192.0.2.1:9").unwrap();
    let own = own.local_addr().unwrap().ip().to_string();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("podnest.db");
    let db = Db::connect(&format!("sqlite://{}", file.display())).await.unwrap();
    let mut shop = Shop::new(db, &POSTGRES).await;
    // As the server itself, because some machines let no container get to their first process.
    let config = Config::from_env().unwrap();
    let server = LocalHost::from_env(&config).unwrap().with_first_process(std::process::id());
    let server = Arc::new(server);
    let ssh = match std::env::var("PODNEST_TEST_OWN_SSH") {
        Ok(key) => {
            let login = Login {
                host: "127.0.0.1".into(),
                port: 22,
                user: "root".into(),
                private_key: Secret::from(std::fs::read_to_string(key).unwrap()),
                host_key: first_contact("127.0.0.1", 22).await.unwrap(),
                via: None,
            };
            Some(Arc::new(SshHost::new(login, &config).unwrap()))
        }
        Err(_) => None,
    };
    let shell = || match &ssh {
        Some(ssh) => Shell::There(ssh.clone()),
        None => Shell::Here(server.clone()),
    };
    let with = Databases::new(shop.db.clone(), shop.secrets.clone(), shop.host.clone());
    let with = with.with_shell(shell());
    let port = free_port();
    shop.open_to_internet(port, true).await;

    // Two clients with other addresses, as the server sees them.
    let networks = ["one", "two"].map(|name| format!("{}-{name}", shop.name));
    for network in &networks {
        docker(&["network", "create", network]).unwrap();
    }
    let range = |network: &str| {
        docker(&["network", "inspect", "-f", "{{(index .IPAM.Config 0).Subnet}}", network]).unwrap()
    };
    let gets_in = |network: &str| {
        let password = format!("PGPASSWORD={FIRST}");
        let url = format!("postgres://shop@{own}:{port}/shop?sslmode=require&connect_timeout=3");
        let run = ["run", "--rm", "--network", network, "-e", &password, POSTGRES.image];
        docker(&[&run[..], &["psql", "-XAt", &url, "-c", "SELECT 1"]].concat()).is_ok()
    };
    let both = || (gets_in(&networks[0]), gets_in(&networks[1]));
    let six = Path::new("/proc/net/if_inet6").exists();
    let six_networks = ["three", "four"].map(|name| format!("{}-{name}", shop.name));
    if six {
        for (network, range) in six_networks.iter().zip(["fd75:2:1::/64", "fd75:2:2::/64"]) {
            docker(&["network", "create", "--ipv6", "--subnet", range, network]).unwrap();
        }
    }
    // The first address of a network is the server itself.
    let both_six = || {
        [("fd75:2:1::1", &six_networks[0]), ("fd75:2:2::1", &six_networks[1])].map(
            |(server, network)| {
                let password = format!("PGPASSWORD={FIRST}");
                let url = format!(
                    "postgres://shop@[{server}]:{port}/shop?sslmode=require&connect_timeout=3"
                );
                let run = ["run", "--rm", "--network", network, "-e", &password, POSTGRES.image];
                let done = docker(&[&run[..], &["psql", "-XAt", &url, "-c", "SELECT 1"]].concat());
                println!("IPv6 {network}: {done:?}");
                done.is_ok()
            },
        )
    };

    // Without a way to the server it does not open at all. What another server had is no proof.
    let allowed = [range(&networks[0])];
    shop.settings(json!({ "memory_mb": 512, "allowed": allowed })).await;
    let tx = shop.db.begin_write().await.unwrap();
    let old = podnest_db::entities::settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("databases.limited_ports:{}", shop.server)),
        value: Set(Some(Json(json!({ port.to_string(): allowed })))),
        ..Default::default()
    };
    podnest_db::entities::settings::Entity::insert(old).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let error = shop.apply().await.unwrap_err();
    assert!(error.public_message().contains("is not in the firewall"), "{error}");
    assert!(shop.container().await.is_none());

    shop.databases = with;
    shop.apply().await.unwrap();
    let first = shop.container().await.unwrap();
    assert_eq!(both(), (true, false));
    assert!(gets_in("host"), "the server itself");
    if six {
        assert_eq!(both_six(), [false, false], "a list with only IPv4");
        let allowed = [range(&networks[0]), "fd75:2:1::/64".into()];
        shop.settings(json!({ "memory_mb": 512, "allowed": allowed })).await;
        shop.apply().await.unwrap();
        assert_eq!((both(), both_six()), ((true, false), [true, false]));
    }

    // Another list needs no restart, and the repair puts it there too.
    shop.settings(json!({ "memory_mb": 512, "allowed": [range(&networks[1])] })).await;
    shop.databases.repair(&shop.server).await.unwrap();
    assert_eq!(both(), (false, true));
    assert_eq!(shop.container().await.unwrap(), first);

    // A list that is longer than one command may be.
    let mut many: Vec<_> = (0..2600)
        .map(|n| format!("2001:db8:aaaa:bbbb:cccc:dddd:eeee:{:x}/128", 0x1000 + n))
        .collect();
    many.push(range(&networks[0]));
    shop.settings(json!({ "memory_mb": 512, "allowed": many })).await;
    shop.apply().await.unwrap();
    assert_eq!(both(), (true, false));

    // Closed during a restore, the old container keeps its port for a while, and so its rule.
    let public = async |port: Option<u16>| {
        let tx = shop.db.begin_write().await.unwrap();
        let mut row = shop.row().await.into_active_model();
        row.public_port = Set(port.map(i64::from));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    };
    let held = podnest_engine::databases::hold(&shop.service).await;
    public(None).await;
    let look = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let seen = both();
        drop(held);
        seen
    };
    let (repaired, seen) = tokio::join!(shop.databases.repair(&shop.server), look);
    repaired.unwrap();
    assert_eq!(seen, (true, false));
    assert_eq!(both(), (false, false));
    shop.databases.repair(&shop.server).await.unwrap();
    public(Some(port)).await;
    shop.apply().await.unwrap();
    assert_eq!(both(), (true, false));

    let first = shop.container().await.unwrap();
    shop.settings(json!({ "memory_mb": 512 })).await;
    shop.apply().await.unwrap();
    assert_eq!(both(), (true, true));
    if six {
        assert_eq!(both_six(), [true, true]);
        for network in &six_networks {
            docker(&["network", "rm", network]).unwrap();
        }
    }
    assert_eq!(shop.container().await.unwrap(), first);
    let left = shell().run("nft list tables; ls /etc", Duration::from_secs(30)).await.unwrap();
    assert!(!left.contains("podnest_databases") && !left.contains("podnest-databases"), "{left}");
    for network in &networks {
        docker(&["network", "rm", network]).unwrap();
    }
}

/// Right after an update, and not only when something refuses to change.
#[tokio::test]
async fn the_team_hears_once_of_data_outside_of_the_volume() {
    both(|db| async move {
        let good = Shop::new(db.clone(), &POSTGRES).await;
        good.apply().await.unwrap();
        good.wants_messages().await;
        let shop = misplaced(db.clone()).await;
        shop.wants_messages().await;
        let now = |name: &str| {
            docker(&["inspect", "-f", "{{.Id}} {{.State.StartedAt}} {{.RestartCount}}", name])
        };
        let before = (now(&good.name), now(&shop.name));

        let clock = SystemClock;
        for _ in 0..2 {
            for one in [&good, &shop] {
                one.databases.tell_misplaced(&clock, &one.server).await.unwrap();
            }
        }
        let told = jobs::Entity::find().all(db.read()).await.unwrap();
        let told: Vec<_> = told.iter().map(|job| &job.payload.0["notice"]).collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["event"], "backup.data_at_risk");
        let text = told[0]["text"].as_str().unwrap();
        for part in ["1. Make a backup", "version 17 and the same image", "3. Connect", "preview 7"]
        {
            assert!(text.contains(part), "{text}");
        }
        let ids = [&*good.service, &*shop.service];
        let noted = area::misplaced(db.read(), ids).await.unwrap();
        let wanted = Misplaced { version: Some("17".into()) };
        assert_eq!(noted, [(shop.service.clone(), wanted)].into());
        assert_eq!((now(&good.name), now(&shop.name)), before);
        assert_eq!(shop.read(FIRST).await.unwrap(), "kept");

        // It is over when the database is deleted.
        shop.change_service(|row| row.deleted_at = Set(Some(1))).await;
        shop.databases.tell_misplaced(&clock, &shop.server).await.unwrap();
        assert!(area::misplaced(db.read(), ids).await.unwrap().is_empty());
        assert_eq!((now(&good.name), now(&shop.name)), before);
    })
    .await;
}
