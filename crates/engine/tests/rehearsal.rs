//! The command before going live is tried on a copy of the database first. These need Docker.

mod world;

use std::{fs, time::Duration};

use podnest_actions::areas::{
    backups::{CreateBackup, CreateStore, Fields},
    databases::{CreateDatabase, NewDatabase},
    deploys::{CancelDeploy, CreateDeploy},
    rehearsal::{RehearsalState, SetRehearsal, last},
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{databases, deploys, jobs},
    kinds::{DeployState, JobState, StoreKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::backups::Backups;
use serde_json::json;
use tokio::time::sleep;
use world::{App, World, docker, run};

const COMMAND: &str = "before_live_command";

/// How a kind of database is used in these tests.
struct Kind {
    engine: &'static str,
    scheme: &'static str,
    port: u16,
    /// An image with the client, in which every program is there that the command needs.
    image: &'static str,
    /// Runs the statement `$1` in the container of the database.
    inside: &'static str,
    /// Runs the statement that follows on the database of `DATABASE_URL` or `DB_HOST`.
    client: &'static str,
}

const POSTGRES: Kind = Kind {
    engine: "postgres",
    scheme: "postgres",
    port: 5432,
    image: "postgres:17-alpine",
    inside: r#"psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "$1""#,
    client: r#"psql -XAt -v ON_ERROR_STOP=1 "$DATABASE_URL" -c "#,
};
const MYSQL: Kind = Kind {
    engine: "mysql",
    scheme: "mysql",
    port: 3306,
    image: "mysql:8.4",
    inside: r#"MYSQL_PWD="$MYSQL_PASSWORD" mysql -N -u "$MYSQL_USER" "$MYSQL_DATABASE" -e "$1""#,
    client: r#"MYSQL_PWD=secret-word mysql -N -h "$DB_HOST" -u "$DB_USER" "$DB_NAME" -e "#,
};
const MARIADB: Kind = Kind {
    engine: "mariadb",
    scheme: "mysql",
    port: 3306,
    image: "mariadb:11.8",
    inside: r#"mariadb -N -u "$MARIADB_USER" -p"$MARIADB_PASSWORD" "$MARIADB_DATABASE" -e "$1""#,
    client: r#"MYSQL_PWD=secret-word mariadb -N -h "$DB_HOST" -u "$DB_USER" "$DB_NAME" -e "#,
};

struct Shop<'a> {
    app: App<'a>,
    world: &'a World,
    kind: &'a Kind,
    database: String,
    name: String,
    store: String,
}

impl<'a> Shop<'a> {
    /// An app with a database that has one table, a backup of it, and this switched on.
    async fn new(world: &'a World, kind: &'a Kind) -> Self {
        let name = new_id("shop").replace('_', "-");
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: name.clone(),
            engine: kind.engine.into(),
            password: Some(Secret::from("secret-word")),
            ..Default::default()
        };
        let database = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;
        let row = databases::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();
        let (user, base) = (row.username.unwrap(), row.database_name.unwrap());

        let app = world.app("site").await;
        let Kind { scheme, port, .. } = kind;
        let url = format!("{scheme}://{user}:secret-word@{name}:{port}/{base}");
        app.env("DATABASE_URL", &url).await;
        for (key, value) in [("DB_HOST", &name), ("DB_USER", &user), ("DB_NAME", &base)] {
            app.env(key, value).await;
        }
        // It never has to answer: only a command that worked comes that far.
        let file =
            format!("FROM {}\nENTRYPOINT []\nCMD sleep 1000\nLABEL shop={name}\n", kind.image);
        app.push(&[("Dockerfile", &file)]);
        app.set("reach", json!("nobody")).await;

        let folder = world.config.data_dir.join("backups");
        fs::create_dir_all(&folder).unwrap();
        let settings =
            Fields::from([("folder".into(), Some(Secret::from(folder.to_str().unwrap())))]);
        let store =
            CreateStore::new(world.team.id.clone(), StoreKind::Local, "Disk".into(), settings);
        let store = world.act(store).await.id;
        let shop = Self { app, world, kind, database, name, store };
        shop.sql("CREATE TABLE items (name varchar(40))");
        shop.sql("INSERT INTO items VALUES ('first')");
        shop
    }

    async fn back_up(&self) {
        self.world.act(CreateBackup::new(&self.database, &self.store)).await;
        self.world.finish().await;
    }

    async fn rehearse(&self, on: bool) {
        self.world.act(SetRehearsal { service_id: self.app.id.clone(), on }).await;
    }

    async fn command(&self, sql: &str, more: &str) {
        let command = format!("{}\"{sql}\" {more}", self.kind.client);
        self.app.set(COMMAND, json!(command)).await;
    }

    fn sql(&self, sql: &str) -> String {
        docker(&["exec", &self.name, "sh", "-c", self.kind.inside, "sql", sql])
    }

    /// Nothing of this deploy's copy is on the server.
    fn nothing_left(&self, deploy: &str) {
        let name = format!("name=check-{deploy}");
        assert_eq!(docker(&["ps", "-aq", "--filter", &name]), "");
        assert_eq!(docker(&["volume", "ls", "-q", "--filter", &name]), "");
    }

    async fn state(&self) -> Option<RehearsalState> {
        last(self.world.cx.db.read(), &self.app.id).await.unwrap().map(|last| last.state)
    }
}

async fn tells_good_from_bad(world: World, kind: &Kind) {
    let shop = Shop::new(&world, kind).await;
    shop.back_up().await;
    shop.rehearse(true).await;
    shop.sql("INSERT INTO items VALUES ('newer than the backup')");

    // The real one would take it. Only the copy shows whether it ran there first.
    shop.command("DROP TABLE items; SELECT * FROM items", "").await;
    let bad: deploys::Model = shop.app.deploy().await;
    let reason = bad.reason.unwrap_or_default();
    assert_eq!(bad.state, DeployState::Failed, "{reason}");
    assert!(reason.contains("on a copy of") && reason.contains("exit code"), "{reason}");
    assert!(reason.contains("items") && !reason.contains("secret-word"), "{reason}");
    assert_eq!(shop.sql("SELECT count(*) FROM items"), "2");
    assert_eq!(shop.state().await, Some(RehearsalState::Failed));
    shop.nothing_left(&bad.id);

    shop.command("ALTER TABLE items ADD COLUMN price int", "").await;
    let good = shop.app.deploy().await;
    assert_eq!(good.state, DeployState::Ready, "{:?}", good.reason);
    let log = world.log(&good.id).await;
    let at = |text: &str| log.iter().position(|line| line.contains(text)).unwrap();
    assert!(at("It worked on a copy of") < at("Running the command before going live"), "{log:?}");
    assert_eq!(shop.sql("SELECT count(*) FROM items WHERE price IS NULL"), "2");
    assert_eq!(shop.state().await, Some(RehearsalState::Passed));
    shop.nothing_left(&good.id);
}

#[test]
fn a_good_and_a_bad_migration_are_told_apart_on_postgres() {
    run(both(|db| async move { tells_good_from_bad(World::on(db).await, &POSTGRES).await }));
}

#[test]
fn a_good_and_a_bad_migration_are_told_apart_on_mysql() {
    run(async { tells_good_from_bad(World::new().await, &MYSQL).await });
}

#[test]
fn a_good_and_a_bad_migration_are_told_apart_on_mariadb() {
    run(async { tells_good_from_bad(World::new().await, &MARIADB).await });
}

#[test]
fn the_command_reaches_nothing_but_the_copy() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, &POSTGRES).await;
        shop.back_up().await;
        shop.rehearse(true).await;
        let address = docker(&[
            "inspect",
            "-f",
            "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            &shop.name,
        ]);
        // By its name, by its address, and the internet. Each would be there for the real command.
        let more = format!(
            "; nc -z -w 3 {name} 5432 && echo reached name; nc -z -w 3 {address} 5432 && echo \
             reached address; nc -z -w 3 1.1.1.1 443 && echo reached internet; ls /sys/class/net; \
             exit 7",
            name = shop.name
        );
        shop.command("INSERT INTO items VALUES ('only in the copy')", &more).await;
        let deploy = shop.app.deploy().await;
        let reason = deploy.reason.unwrap_or_default();
        assert!(reason.contains("INSERT 0 1") && reason.contains("exit code 7"), "{reason}");
        assert!(!reason.contains("reached ") && reason.ends_with("\nlo"), "{reason}");
        assert_eq!(shop.sql("SELECT string_agg(name, ',') FROM items"), "first");

        // The same command does reach the real one without this, so the test above means something.
        shop.rehearse(false).await;
        let deploy = shop.app.deploy().await;
        let reason = deploy.reason.unwrap_or_default();
        assert!(reason.contains("reached name") && reason.contains("reached address"), "{reason}");
        assert_eq!(shop.sql("SELECT count(*) FROM items"), "2");
    });
}

#[test]
fn without_a_copy_the_command_does_not_run() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, &POSTGRES).await;
        shop.rehearse(true).await;
        shop.command("DROP TABLE items", "").await;
        let refused = async |why: &str| {
            let deploy = shop.app.deploy().await;
            let reason = deploy.reason.unwrap_or_default();
            assert_eq!(deploy.state, DeployState::Failed, "{reason}");
            assert!(reason.contains("could not be tried") && reason.contains(why), "{reason}");
            assert_eq!(shop.sql("SELECT count(*) FROM items"), "1");
            shop.nothing_left(&deploy.id);
        };
        refused("no good backup yet").await;
        shop.back_up().await;
        shop.app.env("SETTINGS", &format!("use {} here", shop.name)).await;
        refused("SETTINGS names the database").await;
    });
}

/// Waits until the command runs on the copy.
#[test]
fn a_busy_server_does_not_hold_up_other_deploys() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, &POSTGRES).await;
        shop.back_up().await;
        shop.rehearse(true).await;
        shop.command("DROP TABLE items", "").await;
        // Somebody else's backup is checked at this time, and takes long.
        let other = NewJob {
            kind: JobKind::Verify,
            payload: json!({ "handler": "backups.verify" }),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: world.cx.clock.now_ms(),
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        let other = queue::enqueue(&tx, other).await.unwrap();
        jobs::Entity::update_many()
            .set(jobs::ActiveModel { state: Set(JobState::Running), ..Default::default() })
            .filter(jobs::Column::Id.eq(&other))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let id = shop.app.queue().await;
        for _ in 0..600 {
            world.work.look().await.unwrap();
            if shop.state().await == Some(RehearsalState::Waiting) && world.engine.checking() == 1 {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        // It only waits, so its place is free.
        assert_eq!(world.engine.checking(), 1);
        world.team.clock.advance(Duration::from_secs(29 * 60));
        sleep(Duration::from_secs(2)).await;
        assert_eq!(world.engine.checking(), 1);
        world.team.clock.advance(Duration::from_secs(2 * 60));
        for _ in 0..100 {
            if world.deploy(&id).await.state == DeployState::Failed {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let deploy = world.deploy(&id).await;
        let reason = deploy.reason.unwrap_or_default();
        assert_eq!(deploy.state, DeployState::Failed, "{reason}");
        assert!(reason.contains("Its turn did not come"), "{reason}");
        assert_eq!(shop.sql("SELECT count(*) FROM items"), "1");
        assert_eq!(shop.state().await, None);
        shop.nothing_left(&id);
    });
}

async fn wait_for_command(world: &World, deploy: &str) {
    let name = format!("check-{deploy}-rehearsal-command");
    for _ in 0..600 {
        if world::runs(&name) == Some(true) {
            return;
        }
        // The deploy has saved another job since.
        world.work.look().await.unwrap();
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{name} does not run");
}

#[test]
fn no_copy_is_left_when_engine_is_killed_or_the_deploy_is_stopped() {
    run(async {
        let mut world = World::new().await;
        let (id, app, name);
        {
            let shop = Shop::new(&world, &POSTGRES).await;
            shop.back_up().await;
            shop.rehearse(true).await;
            shop.command("SELECT 1", "; sleep 5").await;
            id = shop.app.queue().await;
            (app, name) = (shop.app.id.clone(), shop.name.clone());
            wait_for_command(&world, &id).await;
            world.work.kill();
        }
        // It goes on from the start, and the deploy after it.
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(31));
        let server = podnest_actions::LOCAL_SERVER;
        podnest_db::queue::recover(&world.cx.db, &*world.cx.clock, server).await.unwrap();
        world.finish().await;
        let deploy = world.deploy(&id).await;
        assert_eq!((deploy.state, deploy.tries), (DeployState::Ready, 2), "{:?}", deploy.reason);
        let left = |id: &str| docker(&["ps", "-aq", "--filter", &format!("name=check-{id}")]);
        assert_eq!(left(&id), "");

        // Nobody comes back to this one: the job is given up, and the check of old copies finds it.
        let next = world.act(CreateDeploy::new(&app, None)).await.id;
        wait_for_command(&world, &next).await;
        world.work.kill();
        world.act(CancelDeploy { id: next.clone() }).await;
        assert_ne!(left(&next), "");
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .set(jobs::ActiveModel { state: Set(JobState::Failed), ..Default::default() })
            .filter(jobs::Column::State.eq(JobState::Running))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        Backups::new(&world.engine).start_checks().await.unwrap();
        assert_eq!(left(&next), "");
        assert_eq!(world::runs(&name), Some(true));
    });
}
