//! Going back to an earlier version together with its database: a real app, a real PostgreSQL and
//! real backups.

mod world;

use std::{
    fs,
    net::TcpListener,
    time::{Duration, Instant},
};

use podnest_actions::{
    areas::{
        backups::{CreatePlan, CreateStore, Fields, GoBackWithDatabase, VERIFY},
        databases::{ConnectApp, CreateDatabase, NewDatabase},
        deploys::{CreateDeploy, Rollback, StartApp, is_stopped},
        notifications::only,
        ports::{SetPorts, WantedPort},
        request_logs::SetRequestLogs,
    },
    preview, undo,
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{
        audit_events, backups, build_logs, databases, deploys, jobs, notification_targets, services,
    },
    kinds::{BackupReason, BackupState, DeployState, DeployTrigger, JobKind, JobState, StoreKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{compose, deploy::undo::watch, repair};
use serde_json::json;
use tokio::time::sleep;
use world::{App, World, docker, run, runs};

/// The first version makes the table, the second one renames its column. Neither works with the
/// other's structure. Each does this when it starts, as many apps do.
const ONE: &str = "CREATE TABLE IF NOT EXISTS items (name text)";
const TWO: &str = "ALTER TABLE items RENAME COLUMN name TO title";

/// An app that prepares its database, and then shows the items in it.
fn version(prepare: &str, column: &str) -> String {
    let answer = format!(
        r#"printf 'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n%s' "$(psql -XAt "$DATABASE_URL" -c "SELECT string_agg({column}, ',') FROM items")""#
    );
    format!(
        "FROM postgres:17-alpine\nENTRYPOINT []\n\
         CMD psql -X \"$DATABASE_URL\" -c '{prepare}'; \
         psql -X \"$DATABASE_URL\" -v ON_ERROR_STOP=1 -c 'SELECT {column} FROM items' || exit 4; \
         while :; do {answer} | nc -l -p $PORT; done\n"
    )
}

/// The same with SQLite: the app gets no address, but the folder with the file.
fn version_with_a_file(prepare: &str, column: &str) -> String {
    format!(
        r#"
import http.server, os, signal, sqlite3
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))

def ask(sql):
    db = sqlite3.connect("/srv/db/app.db", timeout=30, autocommit=True)
    try:
        return db.execute(sql).fetchone()
    finally:
        db.close()

try:
    ask("{prepare}")
except sqlite3.OperationalError as error:
    print(error, flush=True)
ask("SELECT {column} FROM items")

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write((ask("SELECT group_concat({column}, ',') FROM items")[0] or "").encode())

http.server.ThreadingHTTPServer(("", int(os.environ["PORT"])), Answer).serve_forever()
"#
    )
}

struct Shop<'a> {
    world: &'a World,
    app: App<'a>,
    database: String,
    name: String,
}

impl<'a> Shop<'a> {
    async fn new(world: &'a World) -> Self {
        let name = new_id("shop").replace('_', "-");
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: name.clone(),
            engine: "postgres".into(),
            password: Some(Secret::from("secret-word")),
            ..Default::default()
        };
        let database = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;
        let row = databases::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();
        let app = world.app("site").await;
        let (user, base) = (row.username.unwrap(), row.database_name.unwrap());
        app.env("DATABASE_URL", &format!("postgres://{user}:secret-word@{name}:5432/{base}")).await;
        Self { world, app, database, name }
    }

    /// A folder for backups, and a plan that uses it once a year.
    async fn keep_backups(&self) {
        let folder = self.world.config.data_dir.join("backups");
        fs::create_dir_all(&folder).unwrap();
        let folder = Secret::from(folder.to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let store =
            CreateStore::new(self.world.team.id.clone(), StoreKind::Local, "Disk".into(), settings);
        let store = self.world.act(store).await.id;
        let plan =
            CreatePlan::new(self.database.clone(), store, "0 0 1 1 *".into(), None, Some(7), None);
        self.world.act(plan).await;
        self.app.set("save_database", json!(true)).await;
    }

    async fn push(&self, prepare: &str, column: &str) -> deploys::Model {
        // Tests at the same time would otherwise share an image, and the first to end removes it.
        let file = format!("{}LABEL shop={}\n", version(prepare, column), self.name);
        self.app.push(&[("Dockerfile", &file)]);
        self.app.deploy().await
    }

    fn sql(&self, sql: &str) -> String {
        let script =
            r#"psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "$1""#;
        docker(&["exec", &self.name, "sh", "-c", script, "sql", sql])
    }

    /// What a visitor sees. The small server of the app has pauses between two answers.
    async fn shows(&self, text: &str) {
        let start = Instant::now();
        loop {
            let seen = self.world.visit("site.apps.test", "/").await;
            if matches!(&seen, Ok((200, seen)) if seen == text) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{seen:?} is not {text}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn backups(&self, reason: BackupReason) -> Vec<backups::Model> {
        let rows = backups::Entity::find()
            .filter(backups::Column::Reason.eq(reason))
            .order_by_asc(backups::Column::Id);
        rows.all(self.world.cx.db.read()).await.unwrap()
    }

    async fn way_back(&self) -> jobs::Model {
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Restore))
            .order_by_desc(jobs::Column::Id);
        jobs.one(self.world.cx.db.read()).await.unwrap().unwrap()
    }

    /// Why the way back failed.
    async fn error(&self) -> Option<String> {
        self.way_back().await.error
    }

    /// Leaves the job as a crash of engine does after so many tries.
    async fn crashed(&self, tries: i64) {
        let tx = self.world.cx.db.begin_write().await.unwrap();
        jobs::ActiveModel {
            id: Set(self.way_back().await.id),
            state: Set(JobState::Running),
            tries: Set(tries),
            heartbeat_at: Set(Some(0)),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let server = podnest_actions::LOCAL_SERVER;
        let cx = &self.world.cx;
        podnest_db::queue::recover(&cx.db, &*cx.clock, server).await.unwrap();
    }

    /// What the team was told, without the tries to send it again.
    async fn told(&self) -> Vec<String> {
        let all = jobs::Entity::find().all(self.world.cx.db.read()).await.unwrap();
        let all = all.iter().map(|job| &job.payload.0).filter(|job| {
            job["notice"]["event"] == "deploy.rollback_failed" && job["failed_tries"] == 0
        });
        all.map(|job| job["notice"]["text"].as_str().unwrap().to_owned()).collect()
    }

    async fn log(&self, deploy: &str) -> String {
        let rows = build_logs::Entity::find()
            .filter(build_logs::Column::DeployId.eq(deploy))
            .order_by_asc(build_logs::Column::Sequence);
        let rows = rows.all(self.world.cx.db.read()).await.unwrap();
        rows.iter().map(|row| &*row.line).collect::<Vec<_>>().join("\n")
    }

    async fn add_chat(&self) {
        let cx = &self.world.cx;
        let tx = cx.db.begin_write().await.unwrap();
        let id = new_id("ntt");
        let sealed = cx.secrets.seal(b"{}", &format!("notification_targets:{id}")).unwrap();
        notification_targets::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.world.team.id.clone()),
            provider: Set("webhook".into()),
            name: Set("Chat".into()),
            settings_sealed: Set(sealed.into()),
            events: Set(Json(json!(["deploy.*"]))),
        }
        .insert(&*tx)
        .await
        .unwrap();
        only::save(&tx, &id, std::slice::from_ref(&self.app.id)).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[test]
fn it_goes_back_by_itself_only_while_the_database_has_the_same_structure() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.app.set("undo_on_errors", json!(true)).await;
        world.act(SetRequestLogs { service_id: shop.app.id.clone(), on: true }).await;
        let look = async |row: &deploys::Model| {
            world.team.clock.advance(Duration::from_secs(60));
            world.requests(row, 50).await;
            watch(&world.engine).await.unwrap();
            world.finish().await;
            world.deploy(&row.id).await.reason
        };
        let one = shop.push(ONE, "name").await;
        world.team.clock.advance(Duration::from_secs(60));
        world.requests(&one, 0).await;

        // It uses the same table.
        let same = shop.push("SELECT 1", "name").await;
        let reason = look(&same).await.unwrap();
        assert!(reason.contains("went back to deploy #1"), "{reason}");
        assert_eq!(shop.app.live().await.as_ref(), Some(&one.id));

        // This one renames a column, so the version before would break.
        let two = shop.push(TWO, "title").await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        let reason = look(&two).await.unwrap();
        assert!(reason.contains("the structure of its database has changed"), "{reason}");
        assert_eq!(shop.app.live().await.as_ref(), Some(&two.id));
        assert_eq!(world.told_of("deploy.undone").await.len(), 0);

        // An app can also change its database long after it went live.
        world.team.clock.advance(Duration::from_secs(3700));
        world.requests(&two, 0).await;
        let three = shop.push("SELECT 1", "title").await;
        assert_eq!(three.schema_before, three.schema_after);
        shop.sql("CREATE TABLE later (id int)");
        let reason = look(&three).await.unwrap();
        assert!(reason.contains("the structure of its database has changed"), "{reason}");
        assert_eq!(shop.app.live().await.as_ref(), Some(&three.id));

        // Here it changes only while the version before starts again.
        let make = "CREATE TABLE IF NOT EXISTS extra (id int)";
        let four = shop.push(make, "title").await;
        world.team.clock.advance(Duration::from_secs(60));
        world.requests(&four, 0).await;
        shop.sql("DROP TABLE extra");
        let five = shop.push("SELECT 1", "title").await;
        docker(&["rm", "-f", &four.id]);
        let reason = look(&five).await.unwrap();
        assert!(reason.contains("the structure of its database has changed"), "{reason}");
        assert_eq!(shop.app.live().await.as_ref(), Some(&five.id));
        assert_eq!(runs(&four.id), Some(false), "it was started, but nobody needs it");
    });
}

#[test]
fn the_code_and_the_data_go_back_together_and_forth_again() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        let one = shop.push(ONE, "name").await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        shop.sql("INSERT INTO items VALUES ('old')");
        shop.shows("old").await;

        let two = shop.push(TWO, "title").await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(two.schema_before, one.schema_after);
        assert_ne!(two.schema_before, two.schema_after);
        let log = world.log(&two.id).await.join("\n");
        assert!(log.contains("Saved a copy of"), "{log}");
        let saved = shop.backups(BackupReason::BeforeDeploy).await;
        assert_eq!(two.database_backup_id.as_ref(), Some(&saved.last().unwrap().id));
        shop.sql("INSERT INTO items VALUES ('new')");
        shop.shows("old,new").await;

        // The person sees what is lost first, also if only the code goes back.
        let code = Rollback { deploy_id: one.id.clone() };
        let change = preview(&world.cx, &world.team.owner, code).await.unwrap();
        assert!(change.warnings.join(" ").contains("another structure"), "{change:?}");
        let both = GoBackWithDatabase::new(&one.id);
        let change = preview(&world.cx, &world.team.owner, both).await.unwrap();
        assert_eq!(change.after["backup_id"], json!(two.database_backup_id));
        assert!(change.warnings[0].contains("is taken out"), "{change:?}");

        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;
        assert_eq!(shop.error().await, None);
        assert_eq!(shop.app.live().await.as_ref(), Some(&one.id));
        shop.shows("old").await;
        assert_eq!(runs(&two.id), Some(false));

        // Undo brings the newer version back, with everything that was taken out.
        let event = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("deploys.rollback_with_database"))
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        undo(&world.cx, &world.team.owner, &event.id).await.unwrap();
        world.finish().await;
        assert_eq!(shop.error().await, None);
        assert_eq!(shop.app.live().await.as_ref(), Some(&two.id));
        shop.shows("old,new").await;
    }));
}

#[test]
fn a_database_that_is_a_file_goes_back_too() {
    run(async {
        let world = World::new().await;
        let name = new_id("file").replace('_', "-");
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: name.clone(),
            engine: "sqlite".into(),
            ..Default::default()
        };
        let database = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;
        let app = world.app("site").await;
        world.act(ConnectApp::new(&database, &app.id, Some("/srv/db".into()))).await;
        let shop = Shop { world: &world, app, database, name };
        shop.keep_backups().await;
        let push = async |prepare: &str, column: &str| {
            let file = format!(
                "FROM python:3.14-alpine\nCOPY app.py /\nCMD python3 /app.py\nLABEL shop={}\n",
                shop.name
            );
            let app = version_with_a_file(prepare, column);
            shop.app.push(&[("Dockerfile", &file), ("app.py", &app)]);
            let deploy = shop.app.deploy().await;
            assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
            deploy
        };
        let add = |item: &str| {
            let script = format!(
                "import sqlite3; db = sqlite3.connect('/data/app.db', autocommit=True)\n\
                 db.execute(\"INSERT INTO items VALUES ('{item}')\")"
            );
            docker(&["exec", &shop.name, "python3", "-c", &script]);
        };
        let one = push(ONE, "name").await;
        add("old");
        shop.shows("old").await;
        let two = push(TWO, "title").await;
        assert_eq!(two.schema_before, one.schema_after);
        assert_ne!(two.schema_before, two.schema_after);
        add("new");
        shop.shows("old,new").await;

        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;
        assert_eq!(shop.error().await, None);
        assert_eq!(shop.app.live().await.as_ref(), Some(&one.id));
        shop.shows("old").await;
    });
}

#[test]
fn a_version_that_cannot_come_back_changes_nothing() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        shop.add_chat().await;
        let one = shop.push(ONE, "name").await;
        shop.sql("INSERT INTO items VALUES ('old')");
        let two = shop.push(TWO, "title").await;
        shop.sql("INSERT INTO items VALUES ('new')");

        // The image is there, but it no longer starts.
        docker(&["rm", "-f", &one.id]);
        docker(&["tag", "busybox:1.37", one.image.as_ref().unwrap()]);
        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;
        let error = shop.error().await.unwrap();
        assert!(error.contains("nothing was changed"), "{error}");
        assert!(shop.log(&one.id).await.contains("Going back with the database failed"));
        assert_eq!(shop.app.live().await.as_ref(), Some(&two.id));
        assert_eq!(runs(&one.id), None);
        shop.shows("old,new").await;
        assert_eq!(shop.told().await.len(), 1);

        // Engine crashed before the job was over, but the app was live again.
        shop.sql("INSERT INTO items VALUES ('later')");
        shop.crashed(1).await;
        world.finish().await;
        shop.shows("old,new,later").await;
        shop.crashed(2).await;
        repair::repair(&world.engine).await.unwrap();
        world.finish().await;
        shop.shows("old,new,later").await;

        // The copy itself is damaged.
        let copy = &shop.backups(BackupReason::BeforeDeploy).await[1];
        let file = world.config.data_dir.join("backups").join(copy.location.as_ref().unwrap());
        fs::write(file, "damaged").unwrap();
        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;
        let error = shop.error().await.unwrap();
        assert!(error.contains("nothing was changed"), "{error}");
        shop.shows("old,new,later").await;
    });
}

/// Somebody who starts containers of the app right now would start them after the way back looked
/// which ones there are.
#[test]
fn the_way_back_waits_for_who_starts_containers() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        let one = shop.push(ONE, "name").await;
        shop.sql("INSERT INTO items VALUES ('old')");
        let two = shop.push(TWO, "title").await;
        shop.sql("INSERT INTO items VALUES ('new')");

        let held = compose::lock(&shop.app.id).await;
        world.act(GoBackWithDatabase::new(&one.id)).await;
        let starts = async {
            // The app needs 10 seconds to stop.
            sleep(Duration::from_secs(20)).await;
            assert_eq!(runs(&two.id), Some(true), "the way back did not wait");
            drop(held);
        };
        tokio::join!(world.finish(), starts);
        assert_eq!(shop.error().await, None);
        shop.shows("old").await;
    });
}

/// The data is only put back once nothing can write to it.
#[test]
fn all_copies_stop_if_the_way_back_fails_late() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        shop.app.set("copies", json!(2)).await;
        let slow = format!("{ONE}; SELECT pg_sleep(3)");
        let one = shop.push(&slow, "name").await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        shop.sql("INSERT INTO items VALUES ('old')");
        let two = shop.push(TWO, "title").await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        shop.sql("INSERT INTO items VALUES ('new')");
        let all = |id: &str| [runs(id), runs(&format!("{id}-2"))];
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(all(&one.id), [Some(false); 2]);

        world.act(GoBackWithDatabase::new(&one.id)).await;
        let too_late = async {
            let start = Instant::now();
            while all(&one.id) != [Some(true); 2] {
                assert!(start.elapsed() < Duration::from_secs(60));
                sleep(Duration::from_millis(20)).await;
            }
            // They still have to answer, and then the app is not there any more.
            let tx = world.cx.db.begin_write().await.unwrap();
            let id = Set(shop.app.id.clone());
            services::ActiveModel { id, deleted_at: Set(Some(1)), ..Default::default() }
                .update(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(world.finish(), too_late);
        let error = shop.error().await.unwrap();
        assert!(error.contains("does not start"), "{error}");
        // If the app went before they were checked, they are not only stopped but gone.
        assert!(!all(&one.id).contains(&Some(true)), "{:?}", all(&one.id));
        assert_eq!(shop.sql("SELECT string_agg(title, ',') FROM items"), "old,new");
    });
}

#[test]
fn a_crash_on_the_way_back_is_finished_later() {
    run(async {
        let mut world = World::new().await;
        let (one, name, site);
        {
            let shop = Shop::new(&world).await;
            shop.keep_backups().await;
            one = shop.push(ONE, "name").await;
            shop.sql("INSERT INTO items VALUES ('old')");
            let two = shop.push(TWO, "title").await;
            shop.sql("INSERT INTO items VALUES ('new')");
            (name, site) = (shop.name.clone(), shop.app.id.clone());

            world.act(GoBackWithDatabase::new(&one.id)).await;
            world.work.look().await.unwrap();
            let start = Instant::now();
            while !shop
                .backups(BackupReason::BeforeRestore)
                .await
                .iter()
                .any(|copy| copy.state == BackupState::Done)
            {
                assert!(start.elapsed() < Duration::from_secs(60));
                sleep(Duration::from_millis(5)).await;
            }
            world.work.kill();
            assert_eq!(runs(&two.id), Some(false), "it must not write now");
            // Repair does not start it either, because it would change the structure again.
            repair::repair(&world.engine).await.unwrap();
            assert_eq!(runs(&two.id), Some(false));
        }
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(31));
        let server = podnest_actions::LOCAL_SERVER;
        podnest_db::queue::recover(&world.cx.db, &*world.cx.clock, server).await.unwrap();
        world.finish().await;
        let row = services::Entity::find_by_id(&site).one(world.cx.db.read()).await.unwrap();
        assert_eq!(row.unwrap().live_deploy_id, Some(one.id.clone()));
        let sql = r#"psql -XAtq -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "SELECT name FROM items""#;
        assert_eq!(docker(&["exec", &name, "sh", "-c", sql]), "old");
    });
}

#[test]
fn a_command_before_going_live_gets_a_copy_first() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        shop.app.set("save_database", json!(false)).await;
        let one = shop.push(ONE, "name").await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(one.database_backup_id, None, "nobody asked for one");
        shop.sql("INSERT INTO items VALUES (\'old\')");

        // The command changes the structure, and not the app when it starts.
        let command = format!("psql \"$DATABASE_URL\" -v ON_ERROR_STOP=1 -c '{TWO}'");
        shop.app.set("before_live_command", json!(command)).await;
        let two = shop.push("SELECT 1", "title").await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(two.schema_before, one.schema_after);
        assert_ne!(two.schema_before, two.schema_after);
        let log = world.log(&two.id).await.join("\n");
        assert_eq!(log.matches("Saved a copy of").count(), 1, "{log}");
        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;
        assert_eq!(shop.error().await, None);
        shop.shows("old").await;
    });
}

#[test]
fn no_copy_means_no_deploy_if_the_person_wants_one() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        let one = shop.push(ONE, "name").await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert!(one.schema_after.is_some(), "noted without the switch too");
        assert_eq!(one.database_backup_id, None);

        // There is no place for backups yet.
        shop.app.set("save_database", json!(true)).await;
        let two = shop.push(TWO, "title").await;
        assert_eq!(two.state, DeployState::Failed);
        assert!(two.reason.as_ref().unwrap().contains("backup plan"), "{:?}", two.reason);
        assert_eq!(runs(&two.id), None, "it never started");
        assert_eq!(shop.app.live().await, Some(one.id.clone()));
        assert_eq!(shop.sql("SELECT count(name) FROM items"), "0");

        // Without a copy, only the code can go back.
        shop.app.set("save_database", json!(false)).await;
        let three = shop.push(TWO, "title").await;
        assert_eq!(three.state, DeployState::Ready, "{:?}", three.reason);
        let both = GoBackWithDatabase::new(&one.id);
        let error = preview(&world.cx, &world.team.owner, both).await.unwrap_err();
        assert!(error.public_message().contains("no copy"), "{error}");
        let verify = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
        assert!(!verify.iter().any(|job| job.payload.0["handler"] == VERIFY));
    });
}

/// It starts again with its ports while the way back is not over yet.
#[test]
fn an_app_with_a_port_runs_after_the_way_back() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        let server = TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let port = WantedPort { container: 7000, server: Some(server), ..Default::default() };
        world.act(SetPorts { service_id: shop.app.id.clone(), ports: vec![port] }).await;
        let one = shop.push(ONE, "name").await;
        shop.sql("INSERT INTO items VALUES ('old')");
        shop.push(TWO, "title").await;
        world.act(GoBackWithDatabase::new(&one.id)).await;
        world.finish().await;

        assert_eq!(runs(&one.id), Some(true));
        assert_eq!(shop.error().await, None);
        assert_eq!(shop.app.live().await.as_ref(), Some(&one.id));
        assert!(docker(&["port", &one.id]).contains(&server.to_string()));
        shop.shows("old").await;
    });
}

#[test]
fn nobody_else_starts_a_version_meanwhile() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        let one = shop.push(ONE, "name").await;
        shop.sql("INSERT INTO items VALUES ('old')");
        let two = shop.push(TWO, "title").await;
        shop.push("SELECT 3", "title").await;
        world.act(GoBackWithDatabase::new(&one.id)).await;
        // One that was asked for a moment before, and a push.
        docker(&["stop", "-t", "0", &two.id]);
        let tx = world.cx.db.begin_write().await.unwrap();
        let job = podnest_db::queue::NewJob {
            kind: JobKind::Switch,
            payload: json!({ "handler": "rollback", "deploy_id": two.id }),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: 0,
        };
        podnest_db::queue::enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
        let mut push = CreateDeploy::new(&shop.app.id, None);
        push.trigger = DeployTrigger::Push;
        let four = world.act(push).await.id;
        world.finish().await;

        assert_eq!(shop.error().await, None);
        assert_eq!(shop.app.live().await.as_ref(), Some(&one.id));
        assert_eq!(runs(&two.id), Some(false));
        shop.shows("old").await;
        // It waited, and then did not touch the data of the version that is live.
        let four = deploys::Entity::find_by_id(four).one(world.cx.db.read()).await.unwrap();
        let reason = four.unwrap().reason.unwrap();
        assert!(reason.contains("Resume automatic deploys"), "{reason}");
    });
}

#[test]
fn an_app_stays_off_if_nobody_knows_what_its_database_holds() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world).await;
        shop.keep_backups().await;
        shop.add_chat().await;
        let one = shop.push(ONE, "name").await;
        shop.sql("INSERT INTO items VALUES ('old')");
        let two = shop.push(TWO, "title").await;
        world.act(GoBackWithDatabase::new(&one.id)).await;

        // Interrupted twice before the data was touched.
        shop.crashed(2).await;
        repair::repair(&world.engine).await.unwrap();
        repair::repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(shop.app.live().await.as_ref(), Some(&two.id));
        assert!(shop.told().await[0].contains("goes on"));
        shop.shows("old").await;

        // And after the fresh copy was made.
        world.act(GoBackWithDatabase::new(&one.id)).await;
        let copy = shop.backups(BackupReason::BeforeRestore).await.pop().unwrap();
        let tx = world.cx.db.begin_write().await.unwrap();
        let change = backups::ActiveModel {
            id: Set(copy.id),
            state: Set(BackupState::Done),
            ..Default::default()
        };
        change.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        docker(&["stop", "-t", "0", &two.id]);
        // Podnest's own database gave an error, so the job ended without a decision.
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::ActiveModel {
            id: Set(shop.way_back().await.id),
            state: Set(JobState::Failed),
            error: Set(Some("Something went wrong.".into())),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        repair::repair(&world.engine).await.unwrap();
        repair::repair(&world.engine).await.unwrap();
        world.finish().await;
        assert!(is_stopped(world.cx.db.read(), &shop.app.id).await.unwrap());
        assert_eq!(runs(&two.id), Some(false));
        let told = shop.told().await;
        assert!(told.len() == 2 && told[1].contains("The app is off"), "{told:?}");
        let log = shop.log(&one.id).await;
        assert!(log.contains("and then start the app"), "{log}");
        // A person decides.
        world.act(StartApp { id: shop.app.id.clone() }).await;
        world.finish().await;
        shop.shows("old").await;
    });
}
