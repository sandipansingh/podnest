//! Moving Podnest's own data from SQLite to PostgreSQL, run as a real program.

use std::process::Command;

use podnest_actions::{Actor, areas::system::ChangeEmail, first_broken_record, run, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{audit_events, usage_samples, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ConnectionTrait, Database, DbBackend, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryOrder, Statement,
    },
};

struct Move {
    folder: tempfile::TempDir,
    from: String,
    to: String,
}

impl Move {
    async fn new() -> Self {
        let server = std::env::var("PODNEST_TEST_POSTGRES_URL").unwrap();
        let name = new_id("test");
        let admin = Database::connect(&server).await.unwrap();
        admin.execute_unprepared(&format!("CREATE DATABASE {name}")).await.unwrap();
        let (server, _) = server.rsplit_once('/').unwrap();
        let folder = tempfile::tempdir().unwrap();
        let from = format!("sqlite://{}/podnest.db", folder.path().display());
        Self { folder, from, to: format!("{server}/{name}") }
    }

    fn run(&self, from: &str, to: Option<&str>) -> (bool, String) {
        let mut program = Command::new(env!("CARGO_BIN_EXE_podnest-server"));
        program
            .args(["admin", "copy-database"])
            .env("PODNEST_DATA_DIR", self.folder.path())
            .env("PODNEST_DATABASE_URL", from)
            .env_remove("PODNEST_NEW_DATABASE_URL");
        if let Some(to) = to {
            program.env("PODNEST_NEW_DATABASE_URL", to);
        }
        let done = program.output().unwrap();
        (done.status.success(), String::from_utf8([done.stdout, done.stderr].concat()).unwrap())
    }
}

/// How many links between tables PostgreSQL checks.
async fn links(db: &Db) -> i64 {
    let count = "SELECT count(*) AS n FROM pg_constraint WHERE contype = 'f'";
    let row = Statement::from_string(DbBackend::Postgres, count);
    db.read().query_one_raw(row).await.unwrap().unwrap().try_get("", "n").unwrap()
}

#[tokio::test]
async fn everything_moves_to_postgresql() {
    let way = Move::new().await;
    let expected_links = links(&Db::connect(&way.to).await.unwrap()).await;
    assert!(expected_links > 0);

    let (cx, team) = Team::new(Db::connect(&way.from).await.unwrap()).await;
    let change = ChangeEmail { user_id: team.member.id.clone(), email: "new@team.example".into() };
    run(&cx, &Actor::system("terminal"), change).await.unwrap();
    // More rows than one read takes, with every kind of value: number, text, empty and yes or no.
    let tx = cx.db.begin_write().await.unwrap();
    for number in 0..1100 {
        users::ActiveModel {
            id: Set(format!("usr_{number}")),
            email: Set(format!("{number}@many.example")),
            name: Set("Zoë \"Z\" O'Neil 🚀\n$1".to_owned()),
            disabled_at: Set((number % 2 == 0).then_some(number)),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    usage_samples::Entity::insert(usage_samples::ActiveModel {
        id: Set("sample".to_owned()),
        service_id: Set(None),
        server_id: Set(Some("srv".to_owned())),
        at: Set(1),
        cpu_milli: Set(2),
        memory_bytes: Set(i64::MAX),
        disk_bytes: Set(4),
        net_in: Set(5),
        net_out: Set(6),
        ..Default::default()
    })
    .exec_without_returning(cx.db.usage())
    .await
    .unwrap();

    let (ok, text) = way.run(&way.from, Some(&way.to));
    assert!(ok, "{text}");

    let new = Db::connect(&way.to).await.unwrap();
    // Sorted here, because the two databases order text differently.
    let mut before = users::Entity::find().all(cx.db.read()).await.unwrap();
    let mut after = users::Entity::find().all(new.read()).await.unwrap();
    before.sort_by(|a, b| a.id.cmp(&b.id));
    after.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(format!("{before:?}"), format!("{after:?}"));
    let sample = usage_samples::Entity::find().one(new.usage()).await.unwrap().unwrap();
    assert_eq!((sample.memory_bytes, sample.service_id), (i64::MAX, None));

    // The old records are still a whole chain, and the move itself is the newest one.
    assert_eq!(first_broken_record(&new).await.unwrap(), None);
    let old = audit_events::Entity::find().count(cx.db.read()).await.unwrap();
    let last = audit_events::Entity::find()
        .order_by_desc(audit_events::Column::Sequence)
        .all(new.read())
        .await
        .unwrap();
    assert_eq!(last.len() as u64, old + 1);
    assert_eq!(last[0].action, "system.copy_database");
    assert_eq!(links(&new).await, expected_links, "links between tables are checked again");

    // A second try must not mix two installs, and says so.
    let (ok, text) = way.run(&way.from, Some(&way.to));
    assert!(!ok);
    assert!(text.contains("already has data"), "{text}");
}

#[tokio::test]
async fn a_move_that_fails_leaves_the_new_database_empty() {
    let way = Move::new().await;
    let (cx, team) = Team::new(Db::connect(&way.from).await.unwrap()).await;
    // SQLite can keep this character in a text, and PostgreSQL cannot.
    let tx = cx.db.begin_write().await.unwrap();
    let member = users::Entity::find_by_id(&team.member.id).one(&*tx).await.unwrap().unwrap();
    let mut member = member.into_active_model();
    member.name = Set("a\0b".to_owned());
    member.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();

    let (ok, text) = way.run(&way.from, Some(&way.to));
    assert!(!ok);
    assert!(text.contains("users"), "{text}");
    let new = Db::connect(&way.to).await.unwrap();
    assert_eq!(users::Entity::find().count(new.read()).await.unwrap(), 0);
    assert!(links(&new).await > 0);
}

#[tokio::test]
async fn it_only_goes_from_sqlite_to_postgresql() {
    let way = Move::new().await;
    Team::new(Db::connect(&way.from).await.unwrap()).await;
    let other = way.from.replace("podnest.db", "other.db");
    for (from, to, says) in [
        (&way.from, None, "PODNEST_NEW_DATABASE_URL"),
        (&way.from, Some(other.as_str()), "postgres://"),
        (&way.to, Some(way.to.as_str()), "already uses PostgreSQL"),
    ] {
        let (ok, text) = way.run(from, to);
        assert!(!ok);
        assert!(text.contains(says), "{text}");
    }
}

/// Many people choose PostgreSQL right after the install.
#[tokio::test]
async fn a_new_install_moves_before_anyone_has_an_account() {
    let way = Move::new().await;
    Db::connect(&way.from).await.unwrap();
    let (ok, text) = way.run(&way.from, Some(&way.to));
    assert!(ok, "{text}");
    // The first account can still be made there.
    let (cx, _) = Team::new(Db::connect(&way.to).await.unwrap()).await;
    assert_eq!(first_broken_record(&cx.db).await.unwrap(), None);
}
