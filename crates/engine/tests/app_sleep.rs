//! Apps that sleep while nobody visits, with a real app, a real Caddy and the real API. Needs
//! Docker.

mod world;

use std::{
    net::SocketAddr,
    process::Command,
    time::{Duration, Instant},
};

use podnest_actions::areas::{
    app_sleep::{SetAppSleep, is_asleep},
    crons::{CreateCron, CronSpec},
    deploys::{StartApp, StopApp},
    domains::{ACTIVE, Part},
    gate::SetLoginGate,
    settings::ChangeSettings,
    site_rules::ChangeSiteRules,
};
use podnest_api::EngineClient;
use podnest_core::Config;
use podnest_db::{
    entities::{domains, jobs},
    queue::JobKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
    values::Json,
};
use podnest_engine::{repair::repair, work::Every};
use reqwest::Response;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::sleep,
};
use world::{App, World, docker, run, runs};

const MINUTES: u32 = 30;
const DOCKERFILE: &str = "FROM python:3.14-alpine\nCOPY . /app\nCMD exec python /app/app.py\n";
/// Answers with what was sent to it, after `SLOW` seconds for its own start.
const APP: &str = r#"
import os, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
time.sleep(float(os.environ.get("SLOW", "0")))
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self):
        if self.headers.get("Upgrade"):
            self.send_response(101)
            self.send_header("Connection", "Upgrade")
            self.send_header("Upgrade", "websocket")
            self.end_headers()
            while data := self.connection.recv(1024): self.connection.sendall(data)
            self.close_connection = True
            return
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        text = f"{self.command} {self.path} ".encode() + body
        self.send_response(200)
        self.send_header("Content-Length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)
    do_GET = do_POST = answer
ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), App).serve_forever()
"#;

/// Takes the place of the container `podnest-web` and passes everything on to this test.
const WEB: &str = r#"
import socket, sys, threading
def copy(a, b):
    try:
        while data := a.recv(65536): b.sendall(data)
        b.shutdown(socket.SHUT_WR)
    except OSError: pass
server = socket.create_server(("0.0.0.0", 3000))
while True:
    a, _ = server.accept()
    b = socket.create_connection(("host.docker.internal", int(sys.argv[1])))
    for pair in ((a, b), (b, a)): threading.Thread(target=copy, args=pair, daemon=True).start()
"#;

/// The real API behind the name that Caddy knows. Gone with this value.
struct Web(String);

impl Web {
    async fn start(world: &World) -> Self {
        let engine = EngineClient::new(world.engine.config.engine_socket.clone());
        // The gate sends visitors there to sign in.
        let dashboard_domain = Some("podnest.test".to_owned());
        let config = Config { dashboard_domain, ..world.engine.config.clone() };
        let (router, _) = podnest_api::app(world.cx.clone(), engine, &config);
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let router = router.into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let name = world.caddy().replace("-caddy", "-web");
        let network = world.caddy().replace("-caddy", "-base");
        docker(
            &[
                &["run", "-d", "--name", &name, "--network", &network][..],
                &["--network-alias", "podnest-web.podnest"],
                &["--add-host", "host.docker.internal:host-gateway"],
                &["python:3.14-alpine", "python", "-c", WEB, &port],
            ]
            .concat(),
        );
        Self(name)
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
    }
}

async fn every(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    (every.run)(world.engine.clone()).await.unwrap();
}

/// An app that may sleep, and the ID of its live version.
async fn sleeper<'a>(world: &'a World, slow: &str) -> (App<'a>, String) {
    let app = world.app("shop").await;
    app.push(&[("Dockerfile", DOCKERFILE), ("app.py", APP)]);
    app.env("SLOW", slow).await;
    let live = app.deploy().await.id;
    let after_minutes = Some(MINUTES);
    world.act(SetAppSleep { service_id: app.id.clone(), after_minutes }).await;
    world.finish().await;
    (app, live)
}

fn visits(app: &App<'_>) -> String {
    format!("/config/podnest/visits/{}", app.id)
}

/// So much time passes, and nobody visits.
fn pass(world: &World, app: &App<'_>, minutes: u32) {
    let script = r#"touch -d "@$(($(stat -c %Y "$1") - $2 * 60))" "$1""#;
    let file = visits(app);
    docker(&["exec", &world.caddy(), "sh", "-c", script, "sh", &file, &minutes.to_string()]);
    world.team.clock.advance(Duration::from_secs(u64::from(minutes) * 60));
}

fn pass_without_a_file(world: &World, minutes: u32) {
    world.team.clock.advance(Duration::from_secs(u64::from(minutes) * 60));
}

async fn look(world: &World) {
    every(world, "app_sleep").await;
    world.finish().await;
}

async fn asleep(world: &World, app: &App<'_>) -> bool {
    is_asleep(world.cx.db.read(), &app.id).await.unwrap()
}

async fn fall_asleep(world: &World, app: &App<'_>, live: &str) {
    pass(world, app, MINUTES + 1);
    // Whatever else is due for the app goes first, such as the end of its old version.
    world.finish().await;
    look(world).await;
    assert!(asleep(world, app).await);
    assert_eq!(runs(live), Some(false));
}

/// Sends a request while engine works, as it always does outside of tests.
async fn send(world: &World, request: reqwest::RequestBuilder) -> Response {
    let work = async {
        loop {
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        answer = request.timeout(Duration::from_secs(60)).send() => answer.unwrap(),
        () = work => unreachable!(),
    }
}

async fn told(world: &World) -> usize {
    world.told_of("site.down").await.len() + world.told_of("app.crashing").await.len()
}

#[test]
fn an_app_sleeps_after_the_time_and_the_next_visitor_wakes_it() {
    run(async {
        let mut world = World::new().await;
        let _web = Web::start(&world).await;
        world.wants_messages().await;
        world
            .act(ChangeSettings { values: [("monitoring.enabled".into(), json!(true))].into() })
            .await;
        let id = {
            let (app, live) = sleeper(&world, "0").await;
            // Too early.
            pass(&world, &app, MINUTES - 1);
            look(&world).await;
            assert!(!asleep(&world, &app).await);
            // A visit starts the time again, and the uptime check does not.
            assert_eq!(app.visit("/one").await.0, 200);
            pass(&world, &app, MINUTES - 1);
            look(&world).await;
            assert!(!asleep(&world, &app).await);
            let host = "shop.apps.test";
            let check =
                world.ask("GET", host, "/").header("user-agent", "Podnest/1 (uptime check)");
            assert_eq!(check.send().await.unwrap().status(), 200);
            pass(&world, &app, 2);
            look(&world).await;
            assert!(asleep(&world, &app).await);
            assert_eq!(runs(&live), Some(false));
            (app.id.clone(), live)
        };

        // Nothing takes it for a broken app, also not after a restart of engine and Caddy.
        world.restart_engine();
        docker(&["restart", "-t", "1", &world.caddy()]);
        every_until_it_works(&world).await;
        assert_eq!(repair(&world.engine).await.unwrap(), Default::default());
        for _ in 0..3 {
            every(&world, "monitoring").await;
            world.finish().await;
        }
        assert!(is_asleep(world.cx.db.read(), &id.0).await.unwrap());
        assert_eq!(runs(&id.1), Some(false));
        assert_eq!(told(&world).await, 0);

        // What was sent arrives, although the app did not run yet.
        let body = "x".repeat(300_000);
        let post = world.ask("POST", "shop.apps.test", "/order").body(body.clone());
        let answer = send(&world, post).await;
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.text().await.unwrap(), format!("POST /order {body}"));
        world.finish().await;
        assert!(!is_asleep(world.cx.db.read(), &id.0).await.unwrap());
        assert_eq!(runs(&id.1), Some(true));
        // It counts from now on, not from the last time.
        look(&world).await;
        assert_eq!(runs(&id.1), Some(true));
        assert_eq!(told(&world).await, 0);
        // Only times are written down.
        let file = format!("cat /config/podnest/visits/{}", id.0);
        let lines = docker(&["exec", &world.caddy(), "sh", "-c", &file]);
        assert!(!lines.is_empty());
        for line in lines.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(line.as_object().unwrap().keys().collect::<Vec<_>>(), ["ts"]);
        }
    });
}

async fn every_until_it_works(world: &World) {
    let start = Instant::now();
    while let Err(error) = repair(&world.engine).await {
        assert!(start.elapsed() < Duration::from_secs(20), "{error}");
        sleep(Duration::from_millis(200)).await;
    }
}

#[test]
fn a_person_sees_a_page_while_a_slow_app_wakes_up() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "5").await;
        fall_asleep(&world, &app, &live).await;
        let page = || world.ask("GET", "shop.apps.test", "/").header("accept", "text/html");
        let start = Instant::now();
        let answer = send(&world, page()).await;
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(answer.status(), 503);
        assert_eq!(answer.headers()["refresh"], "2");
        assert_eq!(answer.headers()["cache-control"], "no-store");
        assert!(answer.text().await.unwrap().contains("Waking up"));
        // The browser asks again until the app is there.
        loop {
            let answer = send(&world, page()).await;
            if answer.status() == 200 {
                assert_eq!(answer.text().await.unwrap(), "GET / ");
                break;
            }
            assert_eq!(answer.status(), 503, "never a page about an error");
            assert!(start.elapsed() < Duration::from_secs(30));
            sleep(Duration::from_millis(200)).await;
        }
    });
}

#[test]
fn whoever_may_not_come_in_wakes_nobody() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "0").await;
        let host = "shop.apps.test";
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        fall_asleep(&world, &app, &live).await;
        let page = || world.ask("GET", host, "/").header("accept", "text/html");
        assert_eq!(send(&world, page()).await.status(), 302);
        assert_eq!(send(&world, world.ask("POST", host, "/")).await.status(), 401);
        assert!(asleep(&world, &app).await);

        world.act(SetLoginGate { service_id: app.id.clone(), on: false }).await;
        let mut rules = ChangeSiteRules::new(&app.id);
        rules.allow_ips = Some(vec!["203.0.113.7".into()]);
        world.act(rules).await;
        world.finish().await;
        // A new config is there about a second later.
        sleep(Duration::from_secs(2)).await;
        assert_eq!(send(&world, page()).await.status(), 403);
        assert!(asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(false));
        // Nobody but Caddy can ask to wake an app.
        let ask = world.ask("GET", host, "/api/v1/gate/asleep");
        assert_eq!(send(&world, ask).await.status(), 403);

        let mut rules = ChangeSiteRules::new(&app.id);
        rules.allow_ips = Some(vec![]);
        world.act(rules).await;
        world.finish().await;
        sleep(Duration::from_secs(2)).await;
        assert_eq!(send(&world, page()).await.status(), 200);
    });
}

#[test]
fn an_open_websocket_keeps_an_app_awake() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "0").await;
        let host = "shop.apps.test";
        let (browser, site) = world.browser(host).unwrap();
        let ask = browser.get(format!("{site}/live"));
        let ask = ask.header("connection", "Upgrade").header("upgrade", "websocket");
        let answer = ask.timeout(Duration::from_secs(120)).send().await.unwrap();
        assert_eq!(answer.status(), 101);
        let mut socket = answer.upgrade().await.unwrap();
        pass(&world, &app, MINUTES + 1);
        look(&world).await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(true));
        let mut buffer = [0; 4];
        socket.write_all(b"ping").await.unwrap();
        socket.read_exact(&mut buffer).await.unwrap();
        assert_eq!(&buffer, b"ping");
        drop(socket);
        sleep(Duration::from_secs(1)).await;
        // It ended just now, and that was a visit.
        look(&world).await;
        assert!(!asleep(&world, &app).await);
        fall_asleep(&world, &app, &live).await;
    });
}

#[test]
fn an_open_websocket_at_a_path_of_another_app_keeps_an_app_awake() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, _) = sleeper(&world, "0").await;
        let front = world.app("front").await;
        front.push_text("front");
        front.deploy().await;
        let part =
            Part { path: "/live".into(), service_id: app.id.clone(), port: None, strip: false };
        let domain = domains::ActiveModel {
            id: Set("dom_1".into()),
            service_id: Set(front.id.clone()),
            host: Set("site.test".into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set(ACTIVE.into()),
            parts: Set(Json(json!([part]))),
            ..Default::default()
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        domains::Entity::insert(domain).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        let (browser, site) = world.browser("site.test").unwrap();
        let ask = browser.get(format!("{site}/live"));
        let ask = ask.header("connection", "Upgrade").header("upgrade", "websocket");
        let answer = ask.timeout(Duration::from_secs(120)).send().await.unwrap();
        assert_eq!(answer.status(), 101);
        let socket = answer.upgrade().await.unwrap();
        pass(&world, &app, MINUTES + 1);
        look(&world).await;
        assert!(!asleep(&world, &app).await);
        drop(socket);
    });
}

#[test]
fn a_person_who_changes_a_sleeping_app_gets_what_they_asked_for() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "0").await;
        let after = |after_minutes| SetAppSleep { service_id: app.id.clone(), after_minutes };

        // Switched off, it runs.
        fall_asleep(&world, &app, &live).await;
        world.act(after(None)).await;
        world.finish().await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(true));
        assert_eq!(app.visit("/").await.0, 200);

        // A stopped app stays stopped, and a start ends the sleep.
        world.act(after(Some(MINUTES))).await;
        world.finish().await;
        fall_asleep(&world, &app, &live).await;
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(false));
        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(runs(&live), Some(true));

        // Once only other apps can reach it, no visitor could wake it any more.
        fall_asleep(&world, &app, &live).await;
        app.set("reach", json!("private")).await;
        world.finish().await;
        look(&world).await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(true));
        pass_without_a_file(&world, MINUTES + 1);
        look(&world).await;
        assert_eq!(runs(&live), Some(true));
        app.set("reach", json!("public")).await;
        world.finish().await;
        // Caddy makes the file for its visits again.
        sleep(Duration::from_secs(1)).await;

        // A scheduled job needs the app.
        fall_asleep(&world, &app, &live).await;
        let job = CronSpec::new("Mail", "0 8 * * *", "true");
        world.act(CreateCron::new(app.id.clone(), job)).await;
        look(&world).await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(true));
        pass(&world, &app, MINUTES + 1);
        look(&world).await;
        assert!(!asleep(&world, &app).await);
    });
}

#[test]
fn a_new_version_wakes_a_sleeping_app_and_the_old_one_stays_asleep() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, one) = sleeper(&world, "0").await;
        fall_asleep(&world, &app, &one).await;
        app.push(&[("Dockerfile", DOCKERFILE), ("app.py", APP), ("new", "")]);
        let two = app.deploy().await.id;
        assert!(!asleep(&world, &app).await);
        assert_eq!((runs(&one), runs(&two)), (Some(false), Some(true)));
        assert_eq!(app.visit("/two").await, (200, "GET /two ".into()));
        look(&world).await;
        assert_eq!(runs(&two), Some(true), "the time counts from the new version");
        fall_asleep(&world, &app, &two).await;
    });
}

#[test]
fn an_app_that_cannot_start_after_its_sleep_is_an_ordinary_broken_app() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "0").await;
        fall_asleep(&world, &app, &live).await;
        // Without its image, no start can work.
        docker(&["rm", "-f", &live]);
        let image = world.deploy(&live).await.image.unwrap();
        docker(&["rmi", "-f", &image]);
        let page = world.ask("GET", "shop.apps.test", "/").header("accept", "text/html");
        let answer = send(&world, page).await;
        assert!(answer.status().is_server_error());
        let start = Instant::now();
        while asleep(&world, &app).await {
            assert!(start.elapsed() < Duration::from_secs(20));
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(100)).await;
        }
        // From here on it is watched like every other app, so the team gets its alert.
        world.wants_messages().await;
        let values = [("monitoring.enabled".into(), json!(true))].into();
        world.act(ChangeSettings { values }).await;
        for _ in 0..2 {
            every(&world, "monitoring").await;
            world.finish().await;
        }
        assert_eq!(world.told_of("site.down").await.len(), 1);
    });
}

#[test]
fn an_app_that_hangs_frees_its_place_long_before_its_own_settings_say() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let app = world.app("shop").await;
        app.set("health_timeout_seconds", json!(3600)).await;
        app.push(&[("Dockerfile", DOCKERFILE), ("app.py", APP)]);
        let live = app.deploy().await.id;
        world.act(SetAppSleep { service_id: app.id.clone(), after_minutes: Some(MINUTES) }).await;
        world.finish().await;
        fall_asleep(&world, &app, &live).await;
        // The same image, but now it opens no port.
        docker(&["rm", "-f", &live]);
        let image = world.deploy(&live).await.image.unwrap();
        let folder = tempfile::tempdir().unwrap();
        let file = "FROM python:3.14-alpine\nCMD exec sleep 6000\n";
        std::fs::write(folder.path().join("Dockerfile"), file).unwrap();
        docker(&["build", "-q", "-t", &image, folder.path().to_str().unwrap()]);

        let page = world.ask("GET", "shop.apps.test", "/").header("accept", "text/html");
        assert_eq!(send(&world, page).await.status(), 503);
        let start = Instant::now();
        world.finish().await;
        assert!(start.elapsed() < Duration::from_secs(110), "{:?}", start.elapsed());
        assert!(!asleep(&world, &app).await, "from here on it is an ordinary broken app");
        assert_eq!(runs(&live), Some(true));
    });
}

#[test]
fn visitors_during_a_backup_make_one_job_and_it_wakes_the_app_afterwards() {
    run(async {
        let world = World::new().await;
        let _web = Web::start(&world).await;
        let (app, live) = sleeper(&world, "0").await;
        fall_asleep(&world, &app, &live).await;
        let held = podnest_engine::compose::lock(&app.id).await;
        for _ in 0..2 {
            let page = world.ask("GET", "shop.apps.test", "/").header("accept", "text/html");
            assert_eq!(send(&world, page).await.status(), 503);
        }
        let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Wake));
        assert_eq!(jobs.count(world.cx.db.read()).await.unwrap(), 1);
        assert!(asleep(&world, &app).await);
        drop(held);
        world.team.clock.advance(Duration::from_secs(5));
        world.finish().await;
        assert!(!asleep(&world, &app).await);
        assert_eq!(runs(&live), Some(true));
    });
}
