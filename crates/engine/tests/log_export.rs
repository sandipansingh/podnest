//! Logs of real containers on their way to a stand-in for Loki. They need Docker.

mod world;

use std::{
    collections::BTreeSet,
    net::TcpListener,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use podnest_actions::{
    Action, Cx, Outcome,
    areas::{
        connections::{ChangeConnection, CreateConnection, DeleteConnection},
        databases::{CreateDatabase, NewDatabase, password_place},
        log_export::SetLogTargets,
        projects::CreateProject,
        services::CreateService,
    },
    run as act,
    testing::Team,
    undo,
};
use podnest_core::{Config, Result, Secret, new_id};
use podnest_db::{
    Db,
    entities::{connections, databases, deploys, environments, settings},
    kinds::{ConnectionKind, DeployState, DeployTrigger, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    host::{Host, LocalHost},
    log_export::{self, Pace},
    monitoring::Hosts,
};
use serde_json::{Value, json};
use tokio::{task::JoinHandle, time::sleep};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
use world::{World, docker, run};

const FAST: Pace = Pace {
    look: Duration::from_millis(200),
    gather: Duration::from_millis(100),
    longest_send: Duration::from_secs(15),
    first_wait: Duration::from_millis(100),
    longest_wait: Duration::from_millis(400),
    give_up: Duration::from_secs(600),
    save: Duration::ZERO,
};

/// Deploys of one service have different numbers.
static COUNT: AtomicI64 = AtomicI64::new(1);

struct Here(Arc<LocalHost>);

#[async_trait]
impl Hosts for Here {
    async fn host(&self, _: &str) -> Result<Arc<dyn Host>> {
        Ok(self.0.clone())
    }
}

/// A stand-in for Loki. Podnest never connects to 127.0.0.1, so it is asked at Docker's address.
struct Loki(MockServer);

impl Loki {
    async fn new() -> Self {
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let loki = Self(MockServer::builder().listener(listener).start().await);
        loki.answers(204).await;
        loki
    }

    fn url(&self) -> String {
        url(self.0.address().port())
    }

    /// Forgets what arrived before.
    async fn answers(&self, status: u16) {
        self.0.reset().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(&self.0).await;
    }

    /// Every line that was sent, as `app stream text`, in the order of their times.
    async fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for request in self.0.received_requests().await.unwrap() {
            let body: Value = request.body_json().unwrap();
            for stream in body["streams"].as_array().unwrap() {
                let labels = &stream["stream"];
                let of = |name: &str| labels[name].as_str().unwrap().to_owned();
                for value in stream["values"].as_array().unwrap() {
                    let text = value[1].as_str().unwrap();
                    let at = value[0].as_str().unwrap().to_owned();
                    lines.push((at, format!("{} {} {text}", of("source"), of("stream"))));
                }
            }
        }
        // Stable, so lines of the same moment keep the order in which they came.
        lines.sort_by(|a, b| a.0.cmp(&b.0));
        lines.into_iter().map(|(_, line)| line).collect()
    }

    async fn wait_for(&self, last: &str) -> Vec<String> {
        let start = Instant::now();
        loop {
            let lines = self.lines().await;
            if lines.iter().any(|line| line.ends_with(last)) {
                return lines;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no {last:?} in {lines:?}");
            sleep(Duration::from_millis(50)).await;
        }
    }
}

fn url(port: u16) -> String {
    let format = "{{(index .IPAM.Config 0).Gateway}}";
    format!("http://{}:{port}", docker(&["network", "inspect", "bridge", "-f", format]))
}

struct Install {
    cx: Cx,
    team: Team,
    environment: String,
}

impl Install {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let mut install = Self { cx, team, environment: String::new() };
        let project = install.act(CreateProject::new(&install.team.id, "Shop")).await.id;
        install.environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(install.cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        install
    }

    async fn act<A: Action>(&self, action: A) -> A::Output {
        make(&self.cx, &self.team, action).await
    }

    async fn service(&self, name: &str) -> String {
        self.act(CreateService::new(&self.environment, ServiceKind::App, name)).await.id
    }

    async fn send(&self, service: &str, to: &[&str]) {
        send(&self.cx, &self.team, service, to).await;
    }

    async fn status(&self, connection: &str) -> String {
        let row = connections::Entity::find_by_id(connection).one(self.cx.db.read()).await;
        row.unwrap().unwrap().status
    }

    async fn wait_for_status(&self, connection: &str, status: &str) {
        let start = Instant::now();
        while self.status(connection).await != status {
            assert!(start.elapsed() < Duration::from_secs(20), "it is never {status}");
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn engine(&self, pace: Pace) -> Engine {
        let cx = self.cx.clone();
        let host = LocalHost::new("/var/run/docker.sock".into(), &Config::default());
        let hosts = Here(Arc::new(host));
        Engine(tokio::spawn(async move { log_export::run(&cx, &hosts, pace).await }))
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

    async fn positions(&self) -> Option<Value> {
        let row = settings::Column::Key.eq("log_export_positions");
        let row = settings::Entity::find().filter(row).one(self.cx.db.read()).await.unwrap();
        row.map(|row| row.value.unwrap().0)
    }
}

/// Dropping it is a crash.
struct Engine(JoinHandle<Result<()>>);

impl Drop for Engine {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn make<A: Action>(cx: &Cx, team: &Team, action: A) -> A::Output {
    match act(cx, &team.owner, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn connect(cx: &Cx, team: &Team, loki: &Loki) -> String {
    connect_to(cx, team, "Our logs", loki.url()).await
}

async fn connect_to(cx: &Cx, team: &Team, name: &str, url: String) -> String {
    let settings = [("url".to_owned(), Some(Secret::from(url)))];
    let new = CreateConnection::new(
        team.id.clone(),
        ConnectionKind::Logs,
        "loki".into(),
        name.into(),
        settings.into(),
    );
    make(cx, team, new).await.id
}

async fn send(cx: &Cx, team: &Team, service: &str, to: &[&str]) {
    let connection_ids: BTreeSet<String> = to.iter().map(|id| (*id).to_owned()).collect();
    make(cx, team, SetLogTargets { service_id: service.to_owned(), connection_ids }).await;
}

/// A container as Podnest makes them, which runs a script.
struct App(String);

impl App {
    async fn start(install: &Install, service: &str, script: &str) -> Self {
        let deploy = install.deploy(service, "").await;
        Self::run(&[("service", service), ("deploy", &deploy)], script)
    }

    /// One that writes what `say` tells it.
    async fn quiet(install: &Install, service: &str) -> Self {
        Self::start(install, service, QUIET).await
    }

    fn run(labels: &[(&str, &str)], script: &str) -> Self {
        let labels = labels.iter().chain(&[("managed", "true")]);
        let labels: Vec<_> =
            labels.map(|(name, value)| format!("--label=dev.podnest.{name}={value}")).collect();
        let mut args = vec!["run", "-d"];
        args.extend(labels.iter().map(String::as_str));
        args.extend(["busybox:1.37", "sh", "-c", script]);
        Self(docker(&args))
    }

    fn say(&self, script: &str) {
        docker(&["exec", &self.0, "sh", "-c", &format!("{{ {script}; }} >/proc/1/fd/1")]);
    }
}

const QUIET: &str = "exec tail -f /dev/null";

impl Drop for App {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "-v", &self.0]).output();
    }
}

fn numbers(from: u32, to: u32) -> Vec<String> {
    (from..=to).map(|number| format!("shop out {number}")).collect()
}

#[test]
fn a_line_that_a_deployed_app_writes_arrives() {
    run(async {
        let world = World::new().await;
        let loki = Loki::new().await;
        let logs = connect(&world.cx, &world.team, &loki).await;
        let app = world.app("shop").await;
        send(&world.cx, &world.team, &app.id, &[&logs]).await;
        let script = "echo hello from the shop; exec httpd -f -p $PORT -h /tmp";
        let page = "RUN echo hi > /tmp/index.html";
        // Nobody can hide the log of an app by giving its image a label of Podnest.
        let label = "LABEL dev.podnest.command=cmd_1";
        app.push(&[("Dockerfile", &format!("FROM busybox:1.37\n{label}\n{page}\nCMD {script}\n"))]);
        let deploy = app.deploy().await;
        assert_eq!(deploy.reason, None);
        // Nothing but engine's own loop starts it.
        let start = Instant::now();
        while loki.lines().await.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(30), "nothing arrived");
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(loki.lines().await, ["shop out hello from the shop"]);
        send(&world.cx, &world.team, &app.id, &[]).await;
    });
}

#[tokio::test]
async fn both_streams_arrive_and_nobody_elses() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let blog = install.service("Blog").await;
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let _engine = install.engine(FAST);
        // It is over before anybody looks.
        let _shop =
            App::start(&install, &shop, "echo a; sleep 0.1; echo b >&2; sleep 0.1; echo 'c d'")
                .await;
        let _blog = App::start(&install, &blog, "echo secret; sleep 60").await;
        let expected = ["shop out a", "shop err b", "shop out c d"];
        assert_eq!(loki.wait_for("c d").await, expected);
        install.wait_for_status(&logs, "ok").await;
        // A stopped container is not read again and again.
        sleep(Duration::from_secs(1)).await;
        assert_eq!(loki.lines().await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_target_that_was_down_gets_every_line_once() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (down, up) = (Loki::new().await, Loki::new().await);
        let shop = install.service("Shop").await;
        let a = connect(&install.cx, &install.team, &down).await;
        let b = connect(&install.cx, &install.team, &up).await;
        install.send(&shop, &[&a, &b]).await;
        let app = App::quiet(&install, &shop).await;
        let _engine = install.engine(FAST);
        app.say("seq 1 10");
        down.wait_for(" 10").await;
        down.answers(503).await;
        app.say("seq 11 3000");
        // The other one does not wait for it, and the app does not either.
        assert_eq!(up.wait_for(" 3000").await, numbers(1, 3000));
        install.wait_for_status(&a, "failing").await;
        // It is saved only after the lines have arrived.
        install.wait_for_status(&b, "ok").await;
        down.answers(204).await;
        assert_eq!(down.wait_for(" 3000").await, numbers(11, 3000));
        install.wait_for_status(&a, "ok").await;
    })
    .await;
}

#[tokio::test]
async fn lines_that_are_never_taken_do_not_hold_up_later_ones() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        loki.0.reset().await;
        let refuses = |request: &wiremock::Request| {
            let bad = String::from_utf8_lossy(&request.body).contains("bad");
            ResponseTemplate::new(if bad { 400 } else { 204 })
        };
        Mock::given(any()).respond_with(refuses).mount(&loki.0).await;
        let app = App::quiet(&install, &shop).await;
        let _engine = install.engine(Pace { give_up: Duration::from_secs(2), ..FAST });
        app.say("echo bad");
        install.wait_for_status(&logs, "failing").await;
        // Longer than it takes to give up.
        sleep(Duration::from_secs(4)).await;
        app.say("echo good");
        let lines = loki.wait_for("good").await;
        assert_eq!(lines.last().unwrap(), "shop out good");
        install.wait_for_status(&logs, "ok").await;
    })
    .await;
}

#[tokio::test]
async fn a_restart_of_engine_loses_and_repeats_nothing() {
    both(|db| async move {
        let start = Instant::now();
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let app = App::quiet(&install, &shop).await;
        app.say("echo from before it was switched on");
        sleep(Duration::from_millis(50)).await;
        // The clock of the tests stands still, so it is moved to now, or a little later.
        install.team.clock.advance(start.elapsed());
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        sleep(Duration::from_secs(1)).await;

        let engine = install.engine(FAST);
        app.say("seq 1 5");
        loki.wait_for(" 5").await;
        // Until the position is saved.
        sleep(Duration::from_secs(1)).await;
        drop(engine);
        app.say("seq 6 9");
        let _engine = install.engine(FAST);
        assert_eq!(loki.wait_for(" 9").await, numbers(1, 9));
    })
    .await;
}

#[tokio::test]
async fn it_ends_when_nothing_is_sent_and_leaves_nothing_behind() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        // Without a target it does not even ask Docker.
        let mut engine = install.engine(FAST);
        tokio::time::timeout(Duration::from_secs(2), &mut engine.0)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let app = App::quiet(&install, &shop).await;
        let mut engine = install.engine(FAST);
        app.say("echo one");
        loki.wait_for("one").await;
        sleep(Duration::from_secs(1)).await;
        assert!(install.positions().await.is_some());
        install.send(&shop, &[]).await;
        tokio::time::timeout(Duration::from_secs(5), &mut engine.0)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(install.positions().await, None);
        app.say("echo two");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(loki.lines().await, ["shop out one"]);
    })
    .await;
}

#[tokio::test]
async fn a_changed_address_is_used_at_once() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (old, new) = (Loki::new().await, Loki::new().await);
        let shop = install.service("Shop").await;
        let logs = connect(&install.cx, &install.team, &old).await;
        install.send(&shop, &[&logs]).await;
        let app = App::quiet(&install, &shop).await;
        let _engine = install.engine(FAST);
        app.say("echo one");
        old.wait_for("one").await;
        let settings = [("url".to_owned(), Some(Secret::from(new.url())))].into();
        install.act(ChangeConnection { id: logs, name: None, settings }).await;
        sleep(Duration::from_secs(1)).await;
        app.say("echo two");
        assert_eq!(new.wait_for("two").await, ["shop out two"]);
        assert_eq!(old.lines().await, ["shop out one"]);
    })
    .await;
}

#[tokio::test]
async fn a_target_that_comes_back_goes_on_where_it_was() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let app = App::quiet(&install, &shop).await;
        let _engine = install.engine(FAST);
        app.say("seq 1 5");
        loki.wait_for(" 5").await;
        let gone = act(&install.cx, &install.team.owner, DeleteConnection { id: logs }).await;
        let Outcome::Done { audit_event_id, .. } = gone.unwrap() else { panic!("it waits") };
        sleep(Duration::from_secs(1)).await;
        app.say("seq 6 9");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(loki.lines().await, numbers(1, 5));
        undo(&install.cx, &install.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(loki.wait_for(" 9").await, numbers(1, 9));
    })
    .await;
}

#[tokio::test]
async fn secrets_are_taken_out_with_the_values_of_that_container() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let older = install.deploy(&shop, "older-hunter2").await;
        let newer = install.deploy(&shop, "newer-hunter2").await;
        let older = App::run(&[("service", &shop), ("deploy", &older)], QUIET);
        let newer = App::run(&[("service", &shop), ("deploy", &newer)], QUIET);
        let _engine = install.engine(FAST);
        older.say("echo key is older-hunter2, first");
        loki.wait_for("first").await;
        newer.say("echo key is newer-hunter2, second");
        let expected = ["shop out key is ***, first", "shop out key is ***, second"];
        assert_eq!(loki.wait_for("second").await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_new_password_of_a_running_database_is_taken_out_too() {
    both(|db| async move {
        let install = Install::new(db).await;
        let loki = Loki::new().await;
        let logs = connect(&install.cx, &install.team, &loki).await;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: install.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: "Data".into(),
            engine: "postgres".into(),
            version: Some("17".into()),
            ..Default::default()
        });
        let data = install.act(new.unwrap()).await.id;
        install.send(&data, &[&logs]).await;
        let row = || databases::Entity::find().filter(databases::Column::ServiceId.eq(&data));
        let app = App::run(&[("service", &data)], QUIET);
        let _engine = install.engine(FAST);
        let all = [
            ("first-hunter2", "one"),
            ("second-hunter2", "two"),
            ("second-hunter2-longer", "three"),
        ];
        for (password, end) in all {
            let id = row().one(install.cx.db.read()).await.unwrap().unwrap().id;
            let sealed = install.cx.secrets.seal(password.as_bytes(), &password_place(&id));
            let tx = install.cx.db.begin_write().await.unwrap();
            let mut change = row().one(&*tx).await.unwrap().unwrap().into_active_model();
            change.password_sealed = Set(Some(sealed.unwrap().into()));
            change.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            app.say(&format!("echo password {password}, {end}"));
            let lines = loki.wait_for(end).await;
            assert_eq!(*lines.last().unwrap(), format!("data out password ***, {end}"));
        }
    })
    .await;
}

#[tokio::test]
async fn nothing_leaves_while_its_secrets_are_unknown() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let app = App::run(&[("service", &shop), ("deploy", "dep_gone")], QUIET);
        let _engine = install.engine(FAST);
        app.say("echo key is hunter2-hunter2");
        install.wait_for_status(&logs, "failing").await;
        sleep(Duration::from_secs(1)).await;
        assert!(loki.lines().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn targets_that_never_answer_do_not_hold_up_the_others() {
    both(|db| async move {
        let install = Install::new(db).await;
        // The system takes the connections, but nobody ever reads them.
        let silent = TcpListener::bind("0.0.0.0:0").unwrap();
        let address = url(silent.local_addr().unwrap().port());
        let (mut dead, mut apps) = (Vec::new(), Vec::new());
        // Far more than there is room for at once.
        for number in 0..6 {
            let service = install.service(&format!("Dead {number}")).await;
            let mut targets = Vec::new();
            for target in 0..5 {
                let name = format!("Dead {number} {target}");
                let to = connect_to(&install.cx, &install.team, &name, address.clone()).await;
                targets.push(to);
            }
            install.send(&service, &targets.iter().map(String::as_str).collect::<Vec<_>>()).await;
            apps.push(App::start(&install, &service, &format!("echo hi; {QUIET}")).await);
            dead.extend(targets);
        }
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let app = App::quiet(&install, &shop).await;
        let longest_send = Duration::from_secs(3);
        let _engine = install.engine(Pace { longest_send, ..FAST });
        app.say("echo 0");
        loki.wait_for("shop out 0").await;
        for target in &dead {
            install.wait_for_status(target, "failing").await;
        }
        for number in 1..=5 {
            let start = Instant::now();
            app.say(&format!("echo {number}"));
            loki.wait_for(&format!("shop out {number}")).await;
            let took = start.elapsed();
            assert!(took < Duration::from_secs(2), "line {number} took {took:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_target_gets_nothing_more_right_after_it_is_taken_away() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (loki, shop) = (Loki::new().await, install.service("Shop").await);
        let logs = connect(&install.cx, &install.team, &loki).await;
        install.send(&shop, &[&logs]).await;
        let app = App::quiet(&install, &shop).await;
        // It does not look at the settings again in this test.
        let _engine = install.engine(Pace { look: Duration::from_secs(60), ..FAST });
        app.say("echo one");
        loki.wait_for("one").await;
        // The project may belong to another team now.
        install.send(&shop, &[]).await;
        app.say("echo two");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(loki.lines().await, ["shop out one"]);
    })
    .await;
}
