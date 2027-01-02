//! Logs of real containers on their way to the disk. They need Docker.

use std::{
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use flate2::read::MultiGzDecoder;
use podnest_actions::{
    Action, Cx, Outcome,
    areas::{
        databases::{CreateDatabase, NewDatabase, password_place},
        old_logs::{ClearOldLogs, SavedLine, SetOldLogs, folder_of, of, segments},
        projects::CreateProject,
        services::CreateService,
    },
    run as act,
    testing::Team,
};
use podnest_core::{Config, Result, new_id};
use podnest_db::{
    Db,
    entities::{databases, deploys, environments, services},
    kinds::{DeployState, DeployTrigger, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    host::{Host, LocalHost},
    monitoring::Hosts,
    old_logs::{self, Limits, Pace, Store},
};
use serde_json::json;
use tempfile::TempDir;
use tokio::{task::JoinHandle, time::sleep};

const FAST: Pace = Pace {
    look: Duration::from_millis(200),
    gather: Duration::from_millis(50),
    again: Duration::from_millis(300),
    measure: Duration::from_secs(1),
    containers: 4,
};
const LIMITS: Limits =
    Limits { file: 20_000, service: 10_000_000, together: 10_000_000, free: 1024 };

/// Deploys of one service have different numbers.
static COUNT: AtomicI64 = AtomicI64::new(1);

struct Here(Arc<LocalHost>);

#[async_trait]
impl Hosts for Here {
    async fn host(&self, _: &str) -> Result<Arc<dyn Host>> {
        Ok(self.0.clone())
    }
}

/// Dropping it is a crash.
struct Engine(JoinHandle<Result<()>>);

impl Drop for Engine {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Install {
    cx: Cx,
    team: Team,
    environment: String,
    data: TempDir,
}

impl Install {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = make(&cx, &team, CreateProject::new(&team.id, "Shop")).await.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let install = Self { cx, team, environment, data: tempfile::tempdir().unwrap() };
        install.now();
        install
    }

    /// Docker's times are real ones, so the clock must be right too.
    fn now(&self) {
        let behind = now_ms() - self.cx.clock.now_ms();
        self.team.clock.advance(Duration::from_millis(behind.try_into().unwrap()));
    }

    async fn service(&self, name: &str) -> String {
        let new = CreateService::new(&self.environment, ServiceKind::App, name);
        make(&self.cx, &self.team, new).await.id
    }

    async fn keep(&self, service: &str, on: bool) {
        let set = SetOldLogs { service_id: service.to_owned(), on, days: 7 };
        make(&self.cx, &self.team, set).await;
    }

    fn store(&self) -> Store {
        Store::new(self.data.path().to_owned(), LIMITS)
    }

    fn engine(&self) -> Engine {
        let (cx, store) = (self.cx.clone(), self.store());
        let host = LocalHost::new("/var/run/docker.sock".into(), &Config::default());
        let hosts = Here(Arc::new(host));
        Engine(tokio::spawn(async move { old_logs::run(&cx, &hosts, store, FAST).await }))
    }

    /// Only the row, with one env var.
    async fn deploy(&self, service: &str, key: &str) -> String {
        let id = new_id("dep");
        let env =
            json!({ "KEY": { "value": key, "build_time": false, "secret": true } }).to_string();
        let env = self.cx.secrets.seal(env.as_bytes(), &format!("deploys:{id}")).unwrap();
        let row = deploys::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(service.to_owned()),
            number: Set(COUNT.fetch_add(1, Ordering::Relaxed)),
            state: Set(DeployState::Ready),
            url_id: Set(id.clone()),
            env_sealed: Set(Some(env.into())),
            settings: Set(Json(json!({}))),
            trigger: Set(DeployTrigger::Manual),
            ..Default::default()
        };
        let tx = self.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn app(&self, service: &str, key: &str, script: &str) -> (App, String) {
        let deploy = self.deploy(service, key).await;
        (App::run(&[("service", service), ("deploy", &deploy)], script), deploy)
    }

    fn lines(&self, service: &str) -> Vec<SavedLine> {
        read(&folder_of(self.data.path(), service))
    }

    fn texts(&self, service: &str) -> Vec<String> {
        self.lines(service).into_iter().map(|line| line.text).collect()
    }

    async fn wait_for(&self, service: &str, last: &str) -> Vec<String> {
        let start = Instant::now();
        loop {
            let texts = self.texts(service);
            if texts.iter().any(|text| text == last) {
                return texts;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no {last:?} in {texts:?}");
            sleep(Duration::from_millis(50)).await;
        }
    }
}

fn read(folder: &Path) -> Vec<SavedLine> {
    let mut all = String::new();
    for file in segments(folder).unwrap() {
        // It can be packed just now. The next look finds it.
        let Ok(text) = std::fs::read(&file.path) else { return Vec::new() };
        all += &match file.is_packed() {
            true => std::io::read_to_string(MultiGzDecoder::new(&*text)).unwrap(),
            false => String::from_utf8(text).unwrap(),
        };
    }
    all.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

async fn make<A: Action>(cx: &Cx, team: &Team, action: A) -> A::Output {
    match act(cx, &team.owner, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn docker(args: &[&str]) -> String {
    let done = Command::new("docker").args(args).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// A container as Podnest makes them, which runs a script.
struct App(String);

impl App {
    fn run(labels: &[(&str, &str)], script: &str) -> Self {
        Self::named(None, labels, script)
    }

    fn named(name: Option<&str>, labels: &[(&str, &str)], script: &str) -> Self {
        let labels = labels.iter().chain(&[("managed", "true")]);
        let labels: Vec<_> =
            labels.map(|(name, value)| format!("--label=dev.podnest.{name}={value}")).collect();
        let mut args = vec!["run", "-d"];
        args.extend(labels.iter().map(String::as_str));
        args.extend(name.iter().flat_map(|name| ["--name", name]));
        args.extend(["busybox:1.37", "sh", "-c", script]);
        Self(docker(&args))
    }

    fn say(&self, script: &str) {
        docker(&["exec", &self.0, "sh", "-c", &format!("{{ {script}; }} >/proc/1/fd/1")]);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "-v", &self.0]).output();
    }
}

const QUIET: &str = "exec tail -f /dev/null";

fn count(to: u32) -> String {
    format!("i=0; while [ $i -lt {to} ]; do i=$((i+1)); echo $i; done")
}

fn numbers(to: u32) -> Vec<String> {
    (1..=to).map(|number| number.to_string()).collect()
}

#[tokio::test]
async fn lines_of_all_versions_stay_after_their_containers_are_gone() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (shop, blog) = (install.service("Shop").await, install.service("Blog").await);
        let other = install.app(&blog, "", "echo nobody asked for this").await;
        // It is over before anybody looks.
        let (old, first) = install.app(&shop, "", "echo one; sleep 0.1; echo two >&2").await;
        sleep(Duration::from_millis(500)).await;
        let (new, second) = install.app(&shop, "", &format!("echo three; {QUIET}")).await;
        install.keep(&shop, true).await;
        let _engine = install.engine();
        install.wait_for(&shop, "three").await;
        drop((old, new, other));
        let lines = install.lines(&shop);
        let shown: Vec<_> = lines
            .iter()
            .map(|line| (&*line.text, &*line.source, line.deploy_id.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                ("one", "shop", Some(&*first)),
                ("two", "shop", Some(&*first)),
                ("three", "shop", Some(&*second))
            ]
        );
        assert_eq!(lines[1].stream, podnest_core::Stream::Err);
        assert!(install.lines(&blog).is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_restart_of_engine_loses_no_line_and_saves_none_twice() {
    both(|db| async move {
        let install = Install::new(db).await;
        let shop = install.service("Shop").await;
        install.keep(&shop, true).await;
        let script = format!("{}; {QUIET}", count(3000));
        let (_app, _) = install.app(&shop, "", &script).await;
        // Killed again and again in the middle of it.
        for _ in 0..6 {
            let engine = install.engine();
            sleep(Duration::from_millis(350)).await;
            drop(engine);
        }
        let _engine = install.engine();
        let texts = install.wait_for(&shop, "3000").await;
        assert_eq!(texts, numbers(3000));
        assert!(segments(&folder_of(install.data.path(), &shop)).unwrap().len() > 2);
    })
    .await;
}

#[tokio::test]
async fn secrets_are_hidden_and_unknown_ones_save_nothing() {
    both(|db| async move {
        let install = Install::new(db).await;
        let shop = install.service("Shop").await;
        install.keep(&shop, true).await;
        let (_app, _) =
            install.app(&shop, "hunter2-hunter2", "echo key=hunter2-hunter2.; echo end").await;
        // Its deploy is not known, so nobody can tell which values are secret.
        let _unknown = App::run(&[("service", &shop), ("deploy", "dep_unknown")], "echo who knows");
        // A team can write any label on its own server. With another's deploy, it could try out
        // which values are hidden.
        let other = install.service("Blog").await;
        let theirs = install.deploy(&other, "not-yours-1234").await;
        let _guess =
            App::run(&[("service", &shop), ("deploy", &theirs)], "echo not-yours-1234 or not");
        // A command in a copy of the app is not its log.
        let _command = App::run(&[("service", &shop)], "echo from a command");
        // This name would stand in every line.
        let long = "x".repeat(5000);
        let deploy = install.deploy(&shop, "").await;
        let _long = App::run(
            &[("service", &shop), ("deploy", &deploy), ("compose", &long)],
            &format!("sleep 1; echo long; {QUIET}"),
        );
        let _engine = install.engine();
        install.wait_for(&shop, "end").await;
        install.wait_for(&shop, "long").await;
        sleep(Duration::from_secs(1)).await;
        assert!(install.lines(&shop).iter().all(|line| line.source.len() <= 100));
        assert_eq!(install.texts(&shop), ["key=***.", "end", "long"]);
    })
    .await;
}

#[tokio::test]
async fn a_new_password_of_a_database_is_hidden_too() {
    both(|db| async move {
        let install = Install::new(db).await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: install.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: "Orders".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        let orders = make(&install.cx, &install.team, new.unwrap()).await.id;
        install.keep(&orders, true).await;
        let slug = services::Entity::find_by_id(&orders).one(install.cx.db.read()).await;
        let slug = slug.unwrap().unwrap().slug;
        let app = App::named(Some(&slug), &[("service", &orders)], QUIET);
        // Podnest starts others for a database, too, such as for a move.
        let _helper = App::run(&[("service", &orders)], "echo a helper");
        let _engine = install.engine();
        let all = [
            ("first-password-1", "one"),
            ("second-password-2", "two"),
            ("second-password-2-longer", "three"),
        ];
        for (password, end) in all {
            let row = databases::Entity::find().filter(databases::Column::ServiceId.eq(&orders));
            let row = row.one(install.cx.db.read()).await.unwrap().unwrap();
            let mut change = row.clone().into_active_model();
            let sealed = install.cx.secrets.seal(password.as_bytes(), &password_place(&row.id));
            change.password_sealed = Set(Some(sealed.unwrap().into()));
            let tx = install.cx.db.begin_write().await.unwrap();
            change.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            app.say(&format!("echo with {password}; echo end of {end}"));
            install.wait_for(&orders, &format!("end of {end}")).await;
        }
        let texts = install.texts(&orders);
        let with = "with ***";
        assert_eq!(texts, [with, "end of one", with, "end of two", with, "end of three"]);
        assert!(install.lines(&orders).iter().all(|line| line.deploy_id.is_none()));
    })
    .await;
}

#[tokio::test]
async fn off_means_off_and_cleared_lines_do_not_come_back() {
    both(|db| async move {
        let install = Install::new(db).await;
        let shop = install.service("Shop").await;
        install.keep(&shop, true).await;
        let (app, _) = install.app(&shop, "", QUIET).await;
        app.say("echo a");
        let mut engine = install.engine();
        install.wait_for(&shop, "a").await;

        install.keep(&shop, false).await;
        // With nothing left to do, it ends.
        (&mut engine.0).await.unwrap().unwrap();
        app.say("echo while it was off");
        sleep(Duration::from_millis(50)).await;
        install.now();
        install.keep(&shop, true).await;
        let engine = install.engine();
        app.say("echo b");
        assert_eq!(install.wait_for(&shop, "b").await, ["a", "b"]);

        sleep(Duration::from_millis(50)).await;
        install.now();
        make(&install.cx, &install.team, ClearOldLogs { service_id: shop.clone() }).await;
        let keep = of(install.cx.db.read(), &shop).await.unwrap();
        install.store().tidy(&shop, keep, now_ms()).await.unwrap();
        app.say("echo c");
        assert_eq!(install.wait_for(&shop, "c").await, ["c"]);
        drop(engine);

        // The app is deleted for good, and its row goes with it.
        let tx = install.cx.db.begin_write().await.unwrap();
        let row = podnest_db::entities::settings::Column::Key.eq(format!("old_logs:{shop}"));
        podnest_db::entities::settings::Entity::delete_many().filter(row).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        old_logs::tidy(&install.cx, &install.store()).await.unwrap();
        assert!(!folder_of(install.data.path(), &shop).exists());
    })
    .await;
}

#[tokio::test]
async fn new_containers_never_raise_the_number_that_is_followed() {
    both(|db| async move {
        let install = Install::new(db).await;
        let shop = install.service("Shop").await;
        install.keep(&shop, true).await;
        // The one that comes last is the first in the list.
        let first = install.deploy(&shop, "").await;
        sleep(Duration::from_millis(5)).await;
        let mut apps = Vec::new();
        for number in 1..=4 {
            let script = format!("echo {number}; {QUIET}");
            apps.push(install.app(&shop, "", &script).await.0);
        }
        let _engine = install.engine();
        for number in ["1", "2", "3", "4"] {
            install.wait_for(&shop, number).await;
        }
        let labels = [("service", &*shop), ("deploy", &*first)];
        let _late = App::run(&labels, &format!("echo late; {QUIET}"));
        sleep(Duration::from_secs(2)).await;
        assert!(!install.texts(&shop).contains(&"late".to_owned()));
        // There is a place again.
        apps.pop();
        install.wait_for(&shop, "late").await;
    })
    .await;
}

#[tokio::test]
async fn an_app_in_the_bin_is_not_followed() {
    both(|db| async move {
        let install = Install::new(db).await;
        let shop = install.service("Shop").await;
        install.keep(&shop, true).await;
        let (_app, _) = install.app(&shop, "", "echo gone").await;
        let tx = install.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1))
            .filter(services::Column::Id.eq(&shop))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let _engine = install.engine();
        sleep(Duration::from_secs(1)).await;
        assert!(install.lines(&shop).is_empty());
    })
    .await;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}
