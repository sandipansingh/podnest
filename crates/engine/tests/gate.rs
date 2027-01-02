//! The login gate with a real Caddy, a real app and the real API. Needs Docker.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    process::Command,
    time::{Duration, Instant},
};

use podnest_actions::{
    Actor, Cx, LOCAL_SERVER, Outcome,
    areas::{gate::SetLoginGate, projects::CreateProject},
    run,
    testing::Team,
};
use podnest_api::{EngineClient, guard};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::{deploys, environments, services, sessions},
    kinds::{DeployState, DeployTrigger, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    values::Json,
};
use podnest_engine::routes::{Caddy, Site, SiteTarget, Tls};
use reqwest::{Client, RequestBuilder, Response, header::HeaderMap, redirect::Policy};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::sleep,
};

const CADDY: &str = "caddy:2.11.9-alpine";
const PYTHON: &str = "python:3.14-alpine";
const DASHBOARD: &str = "deploy.test";
/// The address of the app, and the address of one deploy, which no list of Caddy names.
const GATED: [&str; 2] = ["shop.test", "shop-k3x9q2mf7a.test"];
const ASLEEP: &str = "shop-p7w2c4nd1b.test";
/// A deploy whose app speaks only HTTPS.
const SAFE: &str = "shop-h5t8v2rq6s.test";
const START: &str = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"},"apps":{}}"#;

/// Answers with the request it got. It also tries to set Podnest's cookies.
const APP: &str = r#"
import json, ssl, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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
        body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        got = [[name.lower(), value] for name, value in self.headers.items()]
        text = json.dumps({"path": self.path, "body": body, "headers": got}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(text)))
        for name in ["CDN-Cache-Control", "Cloudflare-CDN-Cache-Control", "Surrogate-Control"]:
            self.send_header(name, "public, max-age=600")
        for name in ["podnest_session", "__Host-podnest_gate", " PODNEST_x", "=podnest_session", "mine"]:
            self.send_header("Set-Cookie", name + "=app; Path=/")
        self.end_headers()
        self.wfile.write(text)
    do_GET = do_POST = do_PUT = do_DELETE = do_OPTIONS = answer
server = ThreadingHTTPServer(("0.0.0.0", 8080), App)
if len(sys.argv) > 1:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(sys.argv[1])
    server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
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

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct World {
    id: String,
    folder: tempfile::TempDir,
    caddy: Caddy,
    port: u16,
    client: Client,
    cx: Cx,
    team: Team,
    service_id: String,
    environment: String,
}

impl World {
    async fn new() -> Self {
        let id = format!("gate{}", std::process::id());
        let folder = tempfile::tempdir().unwrap();
        for name in ["run", "config"] {
            std::fs::create_dir(folder.path().join(name)).unwrap();
        }
        std::fs::write(folder.path().join("caddy.json"), START).unwrap();
        let name = |part: &str| format!("{id}-{part}");
        let caddy = Caddy::new(folder.path().join("run/admin.sock")).with_container(name("caddy"));

        // The API, with a database of its own.
        let url = format!("sqlite://{}/db", folder.path().display());
        let (cx, team) = Team::new(podnest_db::Db::connect(&url).await.unwrap()).await;
        let service_id = new_service(&cx, &team).await;
        let config = Config {
            data_dir: folder.path().to_owned(),
            dashboard_domain: Some(DASHBOARD.to_owned()),
            apps_domain: Some("test".to_owned()),
            tls_internal: true,
            certificate_email: None,
            proxies: Vec::new(),
            ..Config::default()
        };
        let engine = EngineClient::new(folder.path().join("engine.sock"));
        let (router, _) = podnest_api::app(cx.clone(), engine, &config);
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let web_port = listener.local_addr().unwrap().port().to_string();
        let router = router.into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, router).await });

        let network = format!("podnest-{id}");
        docker(&["network", "create", "--label", &id, "--subnet", "10.213.77.0/28", &network]);
        let start = |part: &str, more: &[&str], run: &[&str]| {
            let container = name(part);
            let mut args = vec!["run", "-d", "--label", &id, "--network", &network];
            args.extend(["--name", &container]);
            args.extend(more);
            args.extend(run);
            docker(&args);
        };
        start("shop", &[], &[PYTHON, "python", "-c", APP]);
        let made = rcgen::generate_simple_self_signed(["inside.invalid".to_owned()]).unwrap();
        let both = made.cert.pem() + &made.signing_key.serialize_pem();
        std::fs::write(folder.path().join("app.pem"), both).unwrap();
        let pem = format!("{}:/app.pem:ro", folder.path().join("app.pem").display());
        start("safe", &["-v", &pem], &[PYTHON, "python", "-c", APP, "/app.pem"]);
        let host = "host.docker.internal:host-gateway";
        let web = ["--network-alias", "podnest-web.podnest", "--add-host", host];
        start("web", &web, &[PYTHON, "python", "-c", WEB, &web_port]);
        let environment = environment_of(&cx, &service_id).await;
        docker(&["network", "create", "--subnet", "10.213.78.0/28", &network_of(&environment)]);
        for app in ["shop", "safe"] {
            docker(&["network", "connect", &network_of(&environment), &name(app)]);
        }
        // The second one has no container, like a version that sleeps.
        for (deploy, host) in
            [(name("shop"), GATED[1]), (name("asleep"), ASLEEP), (name("safe"), SAFE)]
        {
            new_deploy(&cx, &service_id, &deploy, host).await;
        }
        let owner = folder.path().metadata().unwrap();
        let user = format!("{}:{}", owner.uid(), owner.gid());
        let mount = |from: &str, to: &str| format!("{}:{to}", folder.path().join(from).display());
        let (run, saved) = (mount("run", "/run/caddy"), mount("config", "/config"));
        let first = mount("caddy.json", "/etc/caddy/caddy.json:ro");
        let options =
            ["--user", &user, "-p", "127.0.0.1::80", "-v", &run, "-v", &saved, "-v", &first];
        let command = [CADDY, "caddy", "run", "--config", "/etc/caddy/caddy.json"];
        start("caddy", &options, &command);
        docker(&["network", "connect", &network_of(&environment), &name("caddy")]);
        let port = docker(&["port", &name("caddy"), "80/tcp"]);
        let port = port.lines().next().unwrap().rsplit_once(':').unwrap().1.parse().unwrap();
        // A new connection for each request. Caddy closes the old ones a moment after a change, and
        // a POST that is on its way in one of them fails.
        let client =
            Client::builder().redirect(Policy::none()).no_proxy().pool_max_idle_per_host(0);
        let client = client.build().unwrap();
        let world =
            Self { id: id.clone(), folder, caddy, port, client, cx, team, service_id, environment };
        world.route(false).await;
        world.until(DASHBOARD, "/api/v1/system/health", 200).await;
        world.until(GATED[0], "/", 200).await;
        world
    }

    /// What `engine` makes from the database, with the gate on or off.
    async fn route(&self, gate: bool) {
        let gate = gate.then(|| self.service_id.clone());
        let site = |host: &str, to, gate| Site {
            host: host.into(),
            path: None,
            below: Vec::new(),
            part: None,
            to,
            headers: BTreeMap::new(),
            gate,
            log: None,
            sleep: None,
            rules: Default::default(),
        };
        let app = || SiteTarget::App {
            environment_id: self.id.clone(),
            container: format!("{}-shop", self.id),
            port: 8080,
            https: false,
        };
        let sites = [
            site(DASHBOARD, SiteTarget::Dashboard, None),
            site(GATED[0], app(), gate),
            site("*.test", SiteTarget::Deploys, None),
        ];
        let start = Instant::now();
        while let Err(error) = self.caddy.apply(&sites, &Tls::Off).await {
            assert!(start.elapsed() < Duration::from_secs(20), "{error}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn switch(&self, on: bool) {
        let change = SetLoginGate { service_id: self.service_id.clone(), on };
        run(&self.cx, &self.team.admin, change).await.unwrap();
        self.route(on).await;
    }

    fn ask(&self, method: &str, host: &str, path: &str) -> RequestBuilder {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let method = method.parse().unwrap();
        self.client.request(method, url).header("host", host).header("accept", "text/html")
    }

    /// Follows an `https://` address of this world as a browser with these cookies.
    async fn follow(&self, url: &str, cookie: &str) -> Response {
        let (host, path) = url.strip_prefix("https://").expect(url).split_once('/').unwrap();
        self.ask("GET", host, &format!("/{path}")).header("cookie", cookie).send().await.unwrap()
    }

    async fn until(&self, host: &str, path: &str, status: u16) {
        let start = Instant::now();
        loop {
            let answer = self.ask("GET", host, path).send().await;
            if answer.as_ref().is_ok_and(|answer| answer.status() == status) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{host}{path}: {answer:?}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn session(&self, person: &Actor) -> String {
        let token = guard::new_token("").unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        sessions::Entity::insert(sessions::ActiveModel {
            id: Set(new_id("ses")),
            user_id: Set(person.id.clone()),
            token_hash: Set(guard::hash_token(&token)),
            last_seen_at: Set(self.cx.clock.now_ms()),
            expires_at: Set(self.cx.clock.now_ms() + 60_000),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        format!("{}={token}", guard::SESSION_COOKIE)
    }

    /// The way of a browser from the app to the dashboard and back. Returns its cookies.
    async fn enter(&self, host: &str, path: &str, session: &str) -> String {
        let first = self.ask("GET", host, path).send().await.unwrap();
        let browser = cookies(first.headers())[0].clone();
        let to_app = self.follow(&location(&first), session).await;
        let done = self.follow(&location(&to_app), &browser).await;
        assert_eq!(location(&done), format!("https://{host}{path}"));
        format!("{browser}; {}", cookies(done.headers())[0])
    }

    /// Opens a WebSocket and returns the first line of the answer.
    async fn websocket(&self, cookie: &str) -> (String, TcpStream) {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let ask = format!(
            "GET /live HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-Fetch-Mode: websocket\r\nCookie: {cookie}\r\n\r\n",
            GATED[0]
        );
        socket.write_all(ask.as_bytes()).await.unwrap();
        let mut buffer = [0; 4096];
        let size = socket.read(&mut buffer).await.unwrap();
        let answer = String::from_utf8_lossy(&buffer[..size]);
        (answer.lines().next().unwrap().to_owned(), socket)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let label = format!("label={}", self.id);
        let list = docker(&["ps", "-aq", "--filter", &label]);
        for container in list.lines() {
            if std::thread::panicking() {
                let logs =
                    Command::new("docker").args(["logs", "--tail", "20", container]).output();
                eprintln!("{logs:?}");
            }
            Command::new("docker").args(["rm", "-f", "-v", container]).output().ok();
        }
        for network in [&self.id, &self.environment].map(|id| network_of(id)) {
            Command::new("docker").args(["network", "rm", &network]).output().ok();
        }
        let _ = &self.folder;
    }
}

fn network_of(environment: &str) -> String {
    format!("podnest-{environment}")
}

async fn environment_of(cx: &Cx, service_id: &str) -> String {
    let row = services::Entity::find_by_id(service_id).one(cx.db.read()).await.unwrap();
    row.unwrap().environment_id
}

/// A deploy that was built, at `shop-<url_id>.test`.
async fn new_deploy(cx: &Cx, service_id: &str, id: &str, host: &str) {
    let url_id = host.strip_prefix("shop-").unwrap().strip_suffix(".test").unwrap();
    let tx = cx.db.begin_write().await.unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set(id.to_owned()),
        service_id: Set(service_id.to_owned()),
        number: Set(url_id.bytes().map(i64::from).sum()),
        state: Set(DeployState::Ready),
        image: Set(Some("podnest-app/shop:1".to_owned())),
        url_id: Set(url_id.to_owned()),
        settings: Set(Json(json!({ "port": 8080, "https_inside": host == SAFE }))),
        trigger: Set(DeployTrigger::Manual),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn new_service(cx: &Cx, team: &Team) -> String {
    let project = CreateProject::new(&team.id, "Shop");
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(ServiceKind::App),
        name: Set("Shop".to_owned()),
        slug: Set("shop".to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

/// The cookies an answer sets, as the browser sends them back. An empty line sets none.
fn cookies(headers: &HeaderMap) -> Vec<String> {
    let all = headers.get_all("set-cookie").iter();
    let first = all.map(|cookie| cookie.to_str().unwrap().split(';').next().unwrap().to_owned());
    first.filter(|cookie| !cookie.is_empty()).collect()
}

#[track_caller]
fn location(answer: &Response) -> String {
    assert_eq!(answer.status(), 302, "{answer:?}");
    answer.headers()["location"].to_str().unwrap().to_owned()
}

/// What the app got under this name.
fn got<'a>(app: &'a Value, name: &str) -> Vec<&'a str> {
    let headers = app["headers"].as_array().unwrap().iter();
    headers.filter(|pair| pair[0] == name).map(|pair| pair[1].as_str().unwrap()).collect()
}

/// One world for everything, because starting it takes the most time.
#[tokio::test(flavor = "multi_thread")]
async fn only_members_reach_a_gated_app() {
    let world = World::new().await;
    without_a_gate_cookies_and_headers_are_kept_apart(&world).await;
    world.switch(true).await;
    a_visitor_reaches_nothing(&world).await;
    a_member_reaches_everything(&world).await;
    websockets_need_a_pass_too(&world).await;
    the_dashboard_does_not_believe_a_visitor(&world).await;
    nobody_gets_in_while_web_is_away(&world).await;
    world.switch(false).await;
    for host in GATED {
        assert_eq!(world.ask("GET", host, "/").send().await.unwrap().status(), 200, "{host}");
    }
}

async fn without_a_gate_cookies_and_headers_are_kept_apart(world: &World) {
    let cookie = "podnest_session=a; cart=1;__Host-podnest_gate=b; __Secure-podnest_c=c;  \
                  PODNEST_d=d; my_podnest_e=e; last=2";
    let ask = world.ask("GET", GATED[0], "/").header("cookie", cookie);
    let answer = ask.header("x-podnest-user", "owner").send().await.unwrap();
    assert_eq!(cookies(answer.headers()), ["mine=app"]);
    let app: Value = serde_json::from_str(&answer.text().await.unwrap()).unwrap();
    assert_eq!(got(&app, "cookie"), ["cart=1; my_podnest_e=e; last=2"]);
    assert_eq!(got(&app, "x-podnest-user"), [""; 0]);
}

async fn a_visitor_reaches_nothing(world: &World) {
    let service = world.service_id.as_str();
    for host in GATED.into_iter().chain([ASLEEP]) {
        for path in [
            "/",
            "/app.js",
            "/.well-known/acme-challenge/x",
            "/.podnest/gate/",
            "/.podnest/gate/../../secret",
            "/.podnest/gate%2f..%2f..%2fsecret",
            "/x/../.podnest/other",
            "/api/v1/gate/check",
        ] {
            let answer = world.ask("GET", host, path).send().await.unwrap();
            let to = location(&answer);
            assert!(to.starts_with("https://deploy.test/api/v1/gate/start?"), "{host}{path}: {to}");
        }
        for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
            let answer = world.ask(method, host, "/").body("x").send().await.unwrap();
            assert_eq!(answer.status(), 401, "{method} {host}");
        }
        // Headers that a visitor makes up change nothing.
        let ask = world.ask("POST", host, "/").header("x-podnest-service", "svc_other");
        let ask = ask.header("x-forwarded-method", "GET").header("authorization", "Bearer x");
        assert_eq!(ask.send().await.unwrap().status(), 401);
        let ask = world.ask("GET", host, "/a").header("x-forwarded-uri", "//evil.test");
        assert_eq!(ask.header("x-podnest-service", service).send().await.unwrap().status(), 302);
        // The way in without a code, in both ways of writing it.
        for path in ["/.podnest/gate", "/.podnest/gate?code=v1:AAAA", "/.PODNEST/gate"] {
            let answer = world.ask("GET", host, path).send().await.unwrap();
            assert_eq!(answer.status(), 400, "{path}");
        }
    }
}

async fn a_member_reaches_everything(world: &World) {
    let session = world.session(&world.team.member).await;
    for host in GATED {
        let pass = world.enter(host, "/cart?item=1&size=%C3%A9", &session).await;
        let ask = world.ask("POST", host, "/pay?now=1").body("money");
        let ask = ask.header("cookie", format!("{pass}; cart=1; {session}"));
        let answer = ask.header("authorization", "Bearer for-the-app").send().await.unwrap();
        assert_eq!(answer.status(), 200);
        for name in ["cdn-cache-control", "cloudflare-cdn-cache-control", "surrogate-control"] {
            assert_eq!(answer.headers()[name], "no-store");
        }
        assert_eq!(cookies(answer.headers()), ["mine=app"]);
        let app: Value = serde_json::from_str(&answer.text().await.unwrap()).unwrap();
        assert_eq!((&app["path"], &app["body"]), (&"/pay?now=1".into(), &"money".into()));
        assert_eq!(got(&app, "cookie"), ["cart=1"]);
        assert_eq!(got(&app, "authorization"), ["Bearer for-the-app"]);
        let text = app.to_string().to_lowercase();
        assert!(!text.contains("podnest"), "the app learns nothing about Podnest: {text}");
    }
    let pass = world.enter(SAFE, "/", &session).await;
    let answer = world.ask("GET", SAFE, "/").header("cookie", &pass).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let pass = world.enter(ASLEEP, "/", &session).await;
    let answer = world.ask("GET", ASLEEP, "/").header("cookie", &pass).send().await.unwrap();
    assert_eq!(answer.status(), 503);
    assert!(answer.text().await.unwrap().contains("Waking up"));
    // The pass for one deploy opens no other.
    let answer = world.ask("GET", GATED[1], "/").header("cookie", pass).send().await.unwrap();
    assert_eq!(answer.status(), 302);
}

async fn websockets_need_a_pass_too(world: &World) {
    let (line, _) = world.websocket("").await;
    assert!(line.contains(" 401 "), "{line}");
    let pass = world.enter(GATED[0], "/", &world.session(&world.team.member).await).await;
    let (line, mut socket) = world.websocket(&pass).await;
    assert!(line.contains(" 101 "), "{line}");
    socket.write_all(b"hello").await.unwrap();
    // It may come in parts.
    let mut buffer = [0; 5];
    socket.read_exact(&mut buffer).await.unwrap();
    assert_eq!(&buffer, b"hello");
}

async fn the_dashboard_does_not_believe_a_visitor(world: &World) {
    for path in ["/api/v1/gate/check", "/api/v1/gate/enter"] {
        let ask = world.ask("GET", DASHBOARD, path);
        let answer = ask.header("x-podnest-service", &world.service_id).send().await.unwrap();
        assert_eq!(answer.status(), 404, "{path}");
    }
}

async fn nobody_gets_in_while_web_is_away(world: &World) {
    let pass = world.enter(GATED[0], "/", &world.session(&world.team.member).await).await;
    let web = format!("{}-web", world.id);
    let open = |cookie: String| world.ask("GET", GATED[0], "/").header("cookie", cookie).send();
    docker(&["kill", &web]);
    // A short absence only makes visitors wait.
    let back = async {
        sleep(Duration::from_secs(1)).await;
        docker(&["start", &web]);
    };
    let (answer, ()) = tokio::join!(open(pass.clone()), back);
    assert_eq!(answer.unwrap().status(), 200);
    docker(&["kill", &web]);
    assert!(open(pass).await.unwrap().status().is_server_error());
    docker(&["start", &web]);
    world.until(DASHBOARD, "/api/v1/system/health", 200).await;

    // It accepts the connection and never answers.
    let pass = world.enter(GATED[0], "/", &world.session(&world.team.member).await).await;
    docker(&["pause", &web]);
    let answer = tokio::time::timeout(Duration::from_secs(20), open(pass)).await;
    docker(&["unpause", &web]);
    assert!(answer.expect("no answer in 20 seconds").unwrap().status().is_server_error());
    world.until(DASHBOARD, "/api/v1/system/health", 200).await;
}
