//! Sharing the visitors of an app between servers, with real Caddys and real containers. Each
//! "server" is a Caddy with an app in a network of their own. Needs Docker.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    areas::{
        fronts::{self, Front, SetFront},
        site_rules::{Rules, certificates::facts},
        spread::{Key, NAME, Spread, keys},
    },
    testing::Team,
};
use podnest_db::{
    Db,
    entities::{environments, servers},
    kinds::{ServerKind, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::{
    routes::{Caddy, Certificate, Site, SiteTarget, Tls},
    spread::{Shared, Shares, Way, WayIn, address_of},
};
use reqwest::{Client, RequestBuilder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::sleep,
};

const CADDY: &str = "caddy:2.11.9-alpine";
const PYTHON: &str = "python:3.14-alpine";
const HOST: &str = "shop.test";
const ENVIRONMENT: &str = "env_1";
const DEPLOY: &str = "dep_1";
const TO: &str = "dep_1.podnest-env_1:8080";
/// Another app. Only server 1 has a copy that works.
const OTHER_HOST: &str = "blog.test";
const OTHER: &str = "dep_9";
const START: &str = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"}}"#;

/// Answers with its name. /headers repeats the request's headers, /echo switches to a raw
/// connection as a WebSocket would, /missing is a 404, and /health says 500 while the file /sick
/// exists.
const APP: &str = r#"
import os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        if self.path == "/echo":
            self.send_response(101)
            self.send_header("Connection", "Upgrade")
            self.send_header("Upgrade", "websocket")
            self.end_headers()
            while data := self.connection.recv(1024): self.connection.sendall(data)
            self.close_connection = True
            return
        size = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(size) or sys.argv[1].encode()
        if self.path == "/headers": body = str(self.headers).lower().encode()
        # A sign-in page is a working app too.
        status = 200
        if self.path == "/health": status = 500 if os.path.exists("/sick") else 401
        if self.path == "/missing": status = 404
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    do_POST = do_GET
class Server(ThreadingHTTPServer):
    request_queue_size = 128
Server(("0.0.0.0", 8080), App).serve_forever()
"#;

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// The keys of two servers, made by the real action.
async fn two_keys() -> [Key; 2] {
    use podnest_actions::{
        Outcome,
        areas::{projects::CreateProject, services::CreateService},
        run,
    };
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let (cx, team) = Team::new(Db::connect(&url).await.unwrap()).await;
    let project = run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
    let Outcome::Done { value: project, .. } = project else { panic!("it waits") };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let app = CreateService::new(&environment.id, ServiceKind::App, "Web");
    let Outcome::Done { value: app, .. } = run(&cx, &team.owner, app).await.unwrap() else {
        panic!("it waits")
    };
    let tx = cx.db.begin_write().await.unwrap();
    for id in ["srv_1", "srv_2"] {
        servers::Entity::insert(servers::ActiveModel {
            id: Set(id.into()),
            name: Set(id.into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some(id.into())),
            status: Set("online".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    run(&cx, &team.owner, Spread::new(app.id, ["srv_1", "srv_2"])).await.unwrap();
    let mut keys = keys(&cx, cx.db.read()).await.unwrap();
    ["srv_1", "srv_2"].map(|id| keys.remove(id).unwrap())
}

/// The app's own server is number 0. All are removed at the end.
struct World {
    id: String,
    dir: tempfile::TempDir,
    keys: [Key; 2],
    /// Of the first app, on each server.
    copies: u16,
}

impl World {
    async fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let id = format!("sr{}x{count}", std::process::id());
        let world =
            Self { id, dir: tempfile::tempdir().unwrap(), keys: two_keys().await, copies: 1 };
        docker(&["network", "create", &world.front()]);
        for number in 0..3 {
            world.start_server(number);
            world.start_app(number);
        }
        for number in (0..3).rev() {
            world.apply(number).await;
        }
        world.until_shared(&["0", "1", "2"]).await;
        world
    }

    fn front(&self) -> String {
        format!("{}-front", self.id)
    }

    fn caddy(&self, number: usize) -> String {
        format!("{}-caddy{number}", self.id)
    }

    fn app(&self, number: usize) -> String {
        format!("{}-app{number}", self.id)
    }

    fn more(&self) -> String {
        format!("{}-more", self.id)
    }

    /// One more app on server 1.
    fn start_more(&self, name: &str) {
        let alias = if name.contains('.') { name.into() } else { format!("{name}.podnest-env_1") };
        let app = ["run", "-d", "--name", &self.more(), "--network", &self.network(1)];
        let rest = ["--network-alias", &alias, PYTHON, "python", "-c", APP, "more"];
        docker(&[&app[..], &rest].concat());
    }

    /// A second copy of the first app on a server.
    fn start_second(&self, number: usize) {
        let (container, name) = (format!("{}b", self.app(number)), format!("{number}b"));
        let app = ["run", "-d", "--name", &container, "--network", &self.network(number)];
        let alias = "dep_1-2.podnest-env_1";
        docker(
            &[&app[..], &["--network-alias", alias, PYTHON, "python", "-c", APP, &name]].concat(),
        );
    }

    fn network(&self, number: usize) -> String {
        format!("{}-net{number}", self.id)
    }

    fn start_server(&self, number: usize) {
        let folder = self.dir.path().join(number.to_string());
        for name in ["run", "config", "data"] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
        }
        std::fs::write(folder.join("caddy.json"), START).unwrap();
        let owner = self.dir.path().metadata().unwrap();
        let user = format!("{}:{}", owner.uid(), owner.gid());
        let mount = |from: &str, to: &str| format!("{}:{to}", folder.join(from).display());
        docker(&["network", "create", &self.network(number)]);
        docker(&[
            "run",
            "-d",
            "--name",
            &self.caddy(number),
            "--network",
            &self.front(),
            "--user",
            &user,
            "-p",
            "127.0.0.1::443",
            "-p",
            "127.0.0.1::80",
            "-v",
            &mount("run", "/run/caddy"),
            "-v",
            &mount("config", "/config"),
            "-v",
            &mount("data", "/data"),
            "-v",
            &mount("caddy.json", "/etc/caddy/caddy.json:ro"),
            CADDY,
            "caddy",
            "run",
            "--config",
            "/etc/caddy/caddy.json",
        ]);
        docker(&[
            "network",
            "connect",
            "--gw-priority",
            "-1",
            &self.network(number),
            &self.caddy(number),
        ]);
        let socket = folder.join("run/admin.sock");
        let start = Instant::now();
        while !socket.exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "Caddy does not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// On each real server, the container and its network have the same names. All servers here
    /// share one Docker, so an alias stands in for that.
    fn start_app(&self, number: usize) {
        let alias = TO.split(':').next().unwrap();
        docker(&[
            "run",
            "-d",
            "--name",
            &self.app(number),
            "--network",
            &self.network(number),
            "--network-alias",
            alias,
            PYTHON,
            "python",
            "-c",
            APP,
            &number.to_string(),
        ]);
    }

    async fn apply(&self, number: usize) {
        self.apply_with(number, Rules::default()).await;
    }

    async fn apply_with(&self, number: usize, rules: Rules) {
        assert!(self.apply_all(number, rules, Vec::new()).await.is_empty());
    }

    /// Returns the certificates that were left out.
    async fn apply_all(&self, number: usize, rules: Rules, own: Vec<Certificate>) -> Vec<String> {
        let socket = self.dir.path().join(number.to_string()).join("run/admin.sock");
        let caddy = Caddy::new(socket).with_container(self.caddy(number));
        let site = |host: &str, container: &str, rules, log: &str| Site {
            host: host.into(),
            to: SiteTarget::App {
                environment_id: ENVIRONMENT.into(),
                container: container.into(),
                port: 8080,
                https: false,
            },
            path: None,
            below: Vec::new(),
            part: None,
            headers: BTreeMap::new(),
            gate: None,
            rules,
            log: Some(log.into()),
            sleep: None,
        };
        let shared = |service: &str, keys: &[Key]| Shared {
            address: address_of(service),
            numbers: keys.iter().map(|key| key.number).collect(),
            copies: if service == "svc_1" { self.copies } else { 1 },
            health_path: "/health".into(),
        };
        let shares = match number {
            0 => Shares {
                shared: [
                    (DEPLOY.into(), shared("svc_1", &self.keys)),
                    (OTHER.into(), shared("svc_9", &self.keys[..1])),
                ]
                .into(),
                ways: (1..3)
                    .map(|to| Way {
                        address: format!("{}:443", self.caddy(to)),
                        key: self.keys[to - 1].clone(),
                    })
                    .collect(),
                own: None,
            },
            _ => {
                let key = self.keys[number - 1].clone();
                let own = WayIn { key, environments: [ENVIRONMENT.to_owned()].into() };
                Shares { own: Some(own), ..Default::default() }
            }
        };
        let sites = match number {
            0 => vec![
                site(HOST, DEPLOY, rules, "svc_1"),
                site(OTHER_HOST, OTHER, Rules::default(), "svc_9"),
            ],
            _ => own
                .iter()
                .map(|_| site("good.test", OTHER, Rules::default(), "svc_9"))
                .take(1)
                .collect(),
        };
        caddy.with_shares(shares).apply_with(&sites, &Tls::Internal, own).await.unwrap()
    }

    fn address(&self, number: usize, port: &str) -> SocketAddr {
        let address = docker(&["port", &self.caddy(number), port]);
        address.lines().next().unwrap().parse().unwrap()
    }

    fn client(&self, number: usize) -> (Client, String) {
        self.client_for(number, HOST)
    }

    fn client_for(&self, number: usize, host: &str) -> (Client, String) {
        let address = self.address(number, "443/tcp");
        let client = Client::builder()
            .no_proxy()
            .http1_only()
            .resolve(host, address)
            .danger_accept_invalid_certs(true)
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        (client, format!("https://{host}:{}", address.port()))
    }

    async fn visit(&self, path: &str) -> (u16, String) {
        let (client, url) = self.client(0);
        ask(client.get(url + path)).await.unwrap()
    }

    /// Waits until exactly these get visitors.
    async fn until_shared(&self, names: &[&str]) {
        let start = Instant::now();
        let wanted: BTreeSet<String> = names.iter().map(|name| (*name).to_owned()).collect();
        loop {
            let mut seen = BTreeSet::new();
            for _ in 0..30 {
                let (client, url) = self.client(0);
                seen.insert(match ask(client.get(url + "/")).await {
                    Ok((200, name)) => name,
                    Ok((status, _)) => status.to_string(),
                    // Caddy makes the certificate of a new site just after it has the site.
                    Err(error) if error.is_connect() => {
                        sleep(Duration::from_millis(100)).await;
                        "no connection".to_owned()
                    }
                    Err(error) => panic!("{error:?}"),
                });
            }
            if seen == wanted {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "{seen:?}, not {wanted:?}");
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let run = |args: &[&str]| drop(Command::new("docker").args(args).output());
        run(&["rm", "-fv", &self.more()]);
        for number in 0..3 {
            let second = format!("{}b", self.app(number));
            run(&["rm", "-fv", &self.caddy(number), &self.app(number), &second]);
            run(&["network", "rm", &self.network(number)]);
        }
        run(&["network", "rm", &self.front()]);
    }
}

async fn ask(request: RequestBuilder) -> Result<(u16, String), reqwest::Error> {
    let answer = request.send().await?;
    Ok((answer.status().as_u16(), answer.text().await?))
}

/// Many visitors at once, from now until it is ended.
struct Visitors {
    end: Arc<AtomicBool>,
    all: Vec<tokio::task::JoinHandle<Vec<Visit>>>,
}

struct Visit {
    at: Instant,
    took: Duration,
    /// The name of the copy, or what went wrong.
    result: Result<String, String>,
}

impl Visitors {
    fn start(world: &World) -> Self {
        let end = Arc::new(AtomicBool::new(false));
        let all = (0..8).map(|_| {
            let (end, (client, url)) = (end.clone(), world.client(0));
            tokio::spawn(async move {
                let mut visits = Vec::new();
                while !end.load(Ordering::Relaxed) {
                    let at = Instant::now();
                    let result = match ask(client.get(&url)).await {
                        Ok((200, name)) => Ok(name),
                        Ok((status, text)) => Err(format!("{status} {text}")),
                        Err(error) => Err(format!("{error:?}")),
                    };
                    visits.push(Visit { at, took: at.elapsed(), result });
                    sleep(Duration::from_millis(20)).await;
                }
                visits
            })
        });
        Self { all: all.collect(), end }
    }

    async fn end(self) -> Vec<Visit> {
        self.end.store(true, Ordering::Relaxed);
        let mut visits = Vec::new();
        for visitor in self.all {
            visits.extend(visitor.await.unwrap());
        }
        visits
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_copy_gets_visitors_and_learns_who_they_are() {
    let world = World::new().await;
    let mut names = BTreeMap::<String, u32>::new();
    for _ in 0..90 {
        *names.entry(world.visit("/").await.1).or_default() += 1;
    }
    assert!(names.values().all(|count| *count >= 10), "{names:?}");

    // Each copy sees the real visitor, and nothing of how it was asked.
    let (client, url) = world.client(0);
    let mut seen = 0;
    while seen < 12 {
        let request = client
            .get(format!("{url}/headers"))
            .header("X-Forwarded-For", "6.6.6.6")
            .header("X-Podnest-To", "evil.podnest-env_2:80")
            .header("X-Podnest-Check", "1")
            .header("Authorization", "Bearer mine");
        let (status, headers) = ask(request).await.unwrap();
        assert_eq!(status, 200, "{headers}");
        assert!(headers.contains(&format!("host: {HOST}")), "{headers}");
        assert!(headers.contains("x-forwarded-proto: https"), "{headers}");
        assert!(headers.contains("authorization: bearer mine"), "{headers}");
        let hidden = ["6.6.6.6", "x-podnest", "proxy-authorization", "127.0.0.1"];
        assert!(hidden.iter().all(|part| !headers.contains(part)), "{headers}");
        assert_eq!(headers.matches("x-forwarded-for: ").count(), 1, "{headers}");
        seen += 1;
    }

    // What a visitor sends arrives whole, everywhere.
    let long = "x".repeat(300_000);
    for _ in 0..6 {
        let (status, text) = ask(client.post(&url).body(long.clone())).await.unwrap();
        assert!(status == 200 && text == long, "{status} {}", text.len());
    }

    // The request log names the version, and each visit is in it once.
    let log = |number| {
        let out = Command::new("docker").args(["logs", &world.caddy(number)]).output().unwrap();
        let lines = String::from_utf8(out.stdout).unwrap();
        lines.lines().filter(|line| line.contains("svc_1")).map(str::to_owned).collect::<Vec<_>>()
    };
    sleep(Duration::from_secs(1)).await;
    let lines: Vec<_> = log(0).into_iter().filter(|line| line.contains("/headers")).collect();
    assert_eq!(lines.len(), 12, "{lines:?}");
    assert!(lines.iter().all(|line| line.contains(r#""shared":"dep_1."#)), "{lines:?}");
    assert_eq!((log(1).len(), log(2).len()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_websocket_works_with_every_copy() {
    let world = World::new().await;
    let (client, url) = world.client(0);
    // Open at the same time, so that each copy has some.
    let mut open = Vec::new();
    for _ in 0..6 {
        let request = client.get(format!("{url}/echo")).header("Connection", "Upgrade");
        let answer = request.header("Upgrade", "websocket").send().await.unwrap();
        assert_eq!(answer.status(), 101);
        open.push(answer.upgrade().await.unwrap());
    }
    // A change of the routes does not close them.
    world.apply(1).await;
    world.apply(0).await;
    for stream in &mut open {
        stream.write_all(b"hello").await.unwrap();
        let mut back = [0; 5];
        stream.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"hello");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_stops_costs_no_visitor_an_answer() {
    let world = World::new().await;
    for number in [1, 0] {
        let visitors = Visitors::start(&world);
        sleep(Duration::from_secs(1)).await;
        docker(&["kill", &world.app(number)]);
        sleep(Duration::from_secs(4)).await;
        let visits = visitors.end().await;
        // Nobody can save a request that this copy was just working on.
        let lost: Vec<_> = visits.iter().filter_map(|visit| visit.result.as_ref().err()).collect();
        assert!(
            visits.len() > 200 && lost.len() <= 2,
            "{} of {}: {lost:?}",
            lost.len(),
            visits.len()
        );
        docker(&["start", &world.app(number)]);
        world.until_shared(&["0", "1", "2"]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_fails_takes_no_server_from_another_app() {
    let world = World::new().await;
    world.start_more(OTHER);
    let (client, url) = world.client_for(0, OTHER_HOST);
    let start = Instant::now();
    while ask(client.get(&url)).await.unwrap() != (200, "more".into()) {
        assert!(start.elapsed() < Duration::from_secs(30), "the other app gets no visitors");
        sleep(Duration::from_millis(200)).await;
    }
    sleep(Duration::from_secs(3)).await;

    // The first visitors after this find nobody on server 1.
    docker(&["kill", &world.app(1)]);
    let visitors = Visitors::start(&world);
    let (start, mut lost) = (Instant::now(), Vec::new());
    while start.elapsed() < Duration::from_secs(5) {
        let answer = ask(client.get(&url)).await.unwrap();
        if answer != (200, "more".into()) {
            lost.push(answer);
        }
    }
    visitors.end().await;
    assert!(lost.is_empty(), "{} lost: {:?}", lost.len(), lost[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_server_is_left_out_within_seconds_and_comes_back() {
    let world = World::new().await;
    let visitors = Visitors::start(&world);
    sleep(Duration::from_secs(1)).await;
    // Like a cut cable: nobody says goodbye.
    docker(&["network", "disconnect", "-f", &world.front(), &world.caddy(1)]);
    let cut = Instant::now();
    sleep(Duration::from_secs(8)).await;
    let visits = visitors.end().await;
    // Those who came before the cut was noticed may wait in vain.
    let late: Vec<_> = visits
        .iter()
        .filter(|visit| visit.at > cut + Duration::from_secs(5))
        .filter(|visit| visit.took > Duration::from_secs(1) || visit.result.is_err())
        .map(|visit| (visit.took, &visit.result))
        .collect();
    assert!(late.is_empty(), "{late:?}");
    let lost = visits.iter().filter(|visit| visit.result.is_err()).count();
    assert!(visits.len() > 200 && lost <= 8, "{lost} of {} lost", visits.len());
    world.until_shared(&["0", "2"]).await;

    docker(&["network", "connect", &world.front(), &world.caddy(1)]);
    world.until_shared(&["0", "1", "2"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_without_the_live_version_or_with_errors_gets_nobody() {
    let world = World::new().await;
    // As if it missed the last deploy.
    docker(&["rm", "-f", &world.app(2)]);
    docker(&["exec", &world.app(1), "touch", "/sick"]);
    world.until_shared(&["0"]).await;
    // If all are sick, visitors get what the app itself has to say.
    docker(&["exec", &world.app(0), "touch", "/sick"]);
    sleep(Duration::from_secs(5)).await;
    assert_eq!(world.visit("/").await, (200, "0".into()));
    assert_eq!(world.visit("/health").await.0, 500);
    docker(&["exec", &world.app(1), "rm", "/sick"]);
    world.until_shared(&["1"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_never_looks_like_an_answer() {
    let world = World::new().await;
    let down = BTreeSet::from([502, 503, 504]);
    for with_pages in [false, true] {
        if with_pages {
            let pages = [("404", "nothing"), ("5xx", "down")];
            let pages = pages.map(|(name, page)| (name.to_owned(), page.to_owned())).into();
            world.apply_with(0, Rules { pages, ..Rules::default() }).await;
        }
        world.until_shared(&["0", "1", "2"]).await;
        let (client, url) = world.client(0);
        let person = |path: &str| client.get(format!("{url}{path}")).header("Accept", "text/html");
        for _ in 0..6 {
            let (status, text) = ask(person("/missing")).await.unwrap();
            assert_eq!((status, text == "nothing"), (404, with_pages), "{text}");
            assert_eq!(ask(person("/")).await.unwrap().0, 200);
        }

        docker(&["kill", &world.app(0), &world.app(1), &world.app(2)]);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            for request in [person("/"), client.get(&url), client.post(&url).body("order")] {
                let (status, text) = ask(request).await.unwrap();
                assert!(down.contains(&status), "{status} {text} with pages: {with_pages}");
            }
            let (_, text) = ask(person("/")).await.unwrap();
            assert_eq!(text == "down", with_pages, "{text}");
        }
        docker(&["start", &world.app(0), &world.app(1), &world.app(2)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn certificates_that_people_brought_and_copies_do_not_disturb_each_other() {
    let world = World::new().await;
    let made = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
        rcgen::generate_simple_self_signed(names).unwrap()
    };
    let own = |id: &str, made: &rcgen::CertifiedKey<rcgen::KeyPair>, chain: String| Certificate {
        id: id.into(),
        facts: facts(&made.cert.pem()).unwrap(),
        key: made.signing_key.serialize_pem().into(),
        chain,
    };
    let (good, taken) = (made(&["good.test"]), made(&["good.test", NAME]));
    let all = vec![
        own("crt_taken", &taken, taken.cert.pem()),
        own("crt_empty", &good, String::new()),
        own("crt_good", &good, good.cert.pem()),
    ];
    let left_out = world.apply_all(1, Rules::default(), all).await;
    assert_eq!(left_out, ["crt_taken", "crt_empty"]);
    let client = Client::builder()
        .no_proxy()
        .resolve("good.test", world.address(1, "443/tcp"))
        .danger_accept_invalid_certs(true)
        .tls_info(true)
        .build()
        .unwrap();
    let port = world.address(1, "443/tcp").port();
    let answer = client.get(format!("https://good.test:{port}")).send().await.unwrap();
    let seen = answer.extensions().get::<reqwest::tls::TlsInfo>().unwrap();
    assert_eq!(seen.peer_certificate().unwrap(), &good.cert.der()[..]);
    // Longer than the checks need to notice a wrong certificate.
    sleep(Duration::from_secs(5)).await;
    world.until_shared(&["0", "1", "2"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_gets_no_way_in() {
    let world = World::new().await;
    // Anybody can ask for the name in the certificate.
    let (client, url) = world.client_for(1, NAME);
    let word = format!("Podnest {}", world.keys[0].word.expose());
    let other = format!("Podnest {}", world.keys[1].word.expose());
    let with = |word: Option<&str>, to: &str| {
        let request = client.get(&url).header("X-Podnest-To", to);
        match word {
            Some(word) => request.header("Proxy-Authorization", word),
            None => request,
        }
    };
    assert_eq!(ask(with(Some(&word), TO)).await.unwrap(), (200, "1".into()));
    // Without the word, or with the one of another server, there is no such site.
    let nothing = (404, "There is no site here.".to_owned());
    for word in [None, Some("Podnest "), Some(&*other)] {
        assert_eq!(ask(with(word, TO)).await.unwrap(), nothing);
    }
    let plain = Client::builder().no_proxy().build().unwrap();
    let address = world.address(1, "80/tcp");
    let request = plain
        .get(format!("http://{address}"))
        .header("Host", HOST)
        .header("X-Podnest-To", TO)
        .header("Proxy-Authorization", &word);
    assert_ne!(ask(request).await.unwrap().1, "1");
    // And with it, only the way to apps is open.
    for to in ["podnest-web.podnest:3000", "127.0.0.1:2019", "1.1.1.1:80", "x.podnest-env_1:80/x"] {
        assert_eq!(ask(with(Some(&word), to)).await.unwrap().0, 404, "{to}");
    }

    // This server also runs an app of others, which has no copy here.
    let foreign = "db_1.podnest-env_2";
    world.start_more(foreign);
    let start = Instant::now();
    let direct = ["exec", &world.caddy(1), "wget", "-q", "-O-", &format!("http://{foreign}:8080")];
    while !Command::new("docker").args(direct).output().unwrap().status.success() {
        assert!(start.elapsed() < Duration::from_secs(20), "the other app does not start");
        sleep(Duration::from_millis(200)).await;
    }
    // Nobody learns whether it is there.
    for to in [foreign, "db_2.podnest-env_2", "dep_2.podnest-env_1", "dep_1.podnest-env_12"] {
        let request = with(Some(&word), &format!("{to}:8080"));
        assert_eq!(ask(request).await.unwrap(), (502, String::new()), "{to}");
        let check = with(Some(&word), &format!("{to}:8080")).header("X-Podnest-Check", "1");
        assert_eq!(ask(check).await.unwrap(), (502, String::new()), "{to}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_server_can_have_several_copies() {
    let mut world = World::new().await;
    for number in 0..3 {
        world.start_second(number);
    }
    world.copies = 2;
    world.apply(0).await;
    world.until_shared(&["0", "0b", "1", "1b", "2", "2b"]).await;
    // Each counts for itself.
    docker(&["exec", &format!("{}b", world.app(1)), "touch", "/sick"]);
    docker(&["rm", "-fv", &world.app(0)]);
    world.until_shared(&["0b", "1", "2", "2b"]).await;
    // Another app on the same servers stays with its one copy.
    let (client, url) = world.client_for(0, OTHER_HOST);
    world.start_more(OTHER);
    let start = Instant::now();
    while ask(client.get(&url)).await.unwrap() != (200, "more".into()) {
        assert!(start.elapsed() < Duration::from_secs(20));
        sleep(Duration::from_millis(200)).await;
    }
}

/// How server 1 gets its visitors through server 0, made by the real action.
async fn a_front() -> Front {
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let (cx, team) = Team::new(Db::connect(&url).await.unwrap()).await;
    let tx = cx.db.begin_write().await.unwrap();
    for id in ["srv_0", "srv_1"] {
        servers::Entity::insert(servers::ActiveModel {
            id: Set(id.into()),
            name: Set(id.into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some(id.into())),
            status: Set("online".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let set = SetFront { server_id: "srv_1".into(), through: Some("srv_0".into()) };
    podnest_actions::run(&cx, &team.owner, set).await.unwrap();
    fronts::of(&cx, "srv_1").await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_behind_another_one_knows_its_visitors() {
    let world = World::new().await;
    let front = a_front().await;
    let caddy = |number: usize| {
        let socket = world.dir.path().join(number.to_string()).join("run/admin.sock");
        Caddy::new(socket).with_container(world.caddy(number))
    };
    let site = |to, rules| Site {
        host: HOST.into(),
        to,
        path: None,
        below: Vec::new(),
        part: None,
        headers: BTreeMap::new(),
        gate: None,
        rules,
        log: None,
        sleep: None,
    };
    let there = |rules| {
        let (environment_id, container) = (ENVIRONMENT.into(), DEPLOY.into());
        [site(SiteTarget::App { environment_id, container, port: 8080, https: false }, rules)]
    };
    let behind = caddy(1).with_front(Some(front.key.clone()));
    behind.apply(&there(Rules::default()), &Tls::Internal).await.unwrap();
    let way = Way { address: format!("{}:443", world.caddy(1)), key: front.key.clone() };
    let on = [site(SiteTarget::Elsewhere(Box::new(way)), Rules::default())];
    caddy(0).apply(&on, &Tls::Internal).await.unwrap();
    world.until_shared(&["1"]).await;

    // A visitor with an address of its own, which also tries to make up another one.
    let from_inside = |server: usize, name: &str, path: &str| {
        let ask = format!(
            "import http.client, socket, ssl
c = ssl._create_unverified_context().wrap_socket(socket.create_connection(('{}', 443), 10), server_hostname='{name}')
c.sendall(b'GET {path} HTTP/1.1\\r\\nHost: {HOST}\\r\\nX-Forwarded-For: 9.9.9.9\\r\\nProxy-Authorization: Podnest wrong\\r\\nConnection: close\\r\\n\\r\\n')
a = http.client.HTTPResponse(c); a.begin(); print(a.status, a.read().decode())",
            world.caddy(server)
        );
        docker(&["exec", &world.app(server), "python", "-c", &ask])
    };
    let format =
        format!("{{{{(index .NetworkSettings.Networks {:?}).IPAddress}}}}", world.network(0));
    let visitor = docker(&["inspect", "-f", &format, &world.app(0)]);
    let said = from_inside(0, HOST, "/headers");
    for line in [
        format!("x-forwarded-for: {visitor}"),
        format!("cf-connecting-ip: {visitor}"),
        "x-forwarded-proto: https".into(),
        format!("host: {HOST}"),
    ] {
        assert!(said.contains(&line), "{line} is not in {said}");
    }
    assert!(!said.contains("podnest") && !said.contains("9.9.9.9"), "{said}");
    assert!(!said.contains(front.key.word.expose()));
    // Only the front is believed, and only it brings the certificate.
    let said = from_inside(1, fronts::NAME, "/headers");
    assert!(said.contains("x-forwarded-for: ") && !said.contains("9.9.9.9"), "{said}");
    let (client, url) = world.client(1);
    assert!(client.get(url + "/").send().await.is_err());

    // The rules of the site see the visitor, and who is not known stays out.
    let rules = Rules { allow_ips: vec![visitor.clone()], ..Default::default() };
    behind.apply(&there(rules), &Tls::Internal).await.unwrap();
    assert!(from_inside(0, HOST, "/").starts_with("200 1"));
    assert_eq!(world.visit("/").await.0, 403);
    let rules = Rules { block_ips: vec![visitor], ..Default::default() };
    behind.apply(&there(rules), &Tls::Internal).await.unwrap();
    assert!(from_inside(0, HOST, "/").starts_with("403"));
    behind.apply(&there(Rules::default()), &Tls::Internal).await.unwrap();

    // Stuck, and then away.
    for how in ["pause", "kill"] {
        docker(&[how, &world.caddy(1)]);
        let (status, page) = world.visit("/").await;
        assert!(status == 502 && page.contains("cannot be reached now"), "{how}: {status} {page}");
        if how == "pause" {
            docker(&["unpause", &world.caddy(1)]);
        }
    }
}
