//! The whole system, from an empty server to a site that visitors see: the real programs, Docker,
//! Caddy and Git. It runs with `make e2e`.

#[path = "../../crates/engine/tests/world/repository.rs"]
mod repository;

use std::{
    fs::{self, File},
    net::{IpAddr, UdpSocket},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::first_broken_record;
use podnest_db::{
    Db,
    entities::{audit_events, build_logs, jobs},
    sea_orm::EntityTrait,
    testing::both_urls,
};
use repository::{SITE, commit, git, serve_git};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::time::{interval, sleep, timeout};

/// The container `podnest-web`, which passes everything on to the program of this test.
const WEB: &str = "podnest-test-web";
const PASS_ON: &str = r#"
import socket, sys, threading
def copy(a, b):
    try:
        while data := a.recv(65536): b.sendall(data)
        b.shutdown(socket.SHUT_WR)
    except OSError: pass
server = socket.create_server(("0.0.0.0", 3000))
while True:
    a, _ = server.accept()
    try: b = socket.create_connection(("host.docker.internal", int(sys.argv[1])))
    except OSError:
        a.close()
        continue
    for pair in ((a, b), (b, a)): threading.Thread(target=copy, args=pair, daemon=True).start()
"#;
const CADDY: &str = "podnest-caddy";
const SITE_HOST: &str = "my-shop.apps.test";
const OTHER_HOST: &str = "other.apps.test";
const SECRET: &str = "hunter2";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes the names of a real install in Docker, so only `make e2e` runs it"]
async fn from_git_to_live_and_back() {
    both_urls(async |database| {
        let folder = tempfile::tempdir().unwrap();
        let code = folder.path().join("code/my-shop");
        fs::create_dir_all(&code).unwrap();
        git(&code, &["init", "-q", "-b", "main"]);
        let push = |text: &str| commit(&code, &[("Dockerfile", SITE), ("www/index.html", text)]);
        let first = push("version one");
        let address = serve_git(folder.path().join("code"), own_address()).await;
        let mut podnest = Podnest::start(folder.path(), &database).await;

        // A new owner, a project and an app.
        fs::write(folder.path().join("data/setup-token"), "a-setup-token-for-tests").unwrap();
        podnest.set_up().await;
        let me = podnest.get("/me").await;
        let team = &me["teams"][0]["id"];
        let new = json!({ "team_id": team, "name": "My Shop" });
        let project = podnest.post("/projects", new).await;
        let line = format!("/environments?project_id={}", text(&project["id"]));
        let environments = podnest.get(&line).await;
        let app = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "My Shop",
            "source": { "kind": "git", "repo": format!("http://{address}/my-shop/.git") },
        });
        let app = podnest.post("/services", app).await;
        let app = text(&app["id"]);
        let secret = json!({ "name": "SHOP_KEY", "value": SECRET });
        podnest.post(&format!("/services/{app}/env-vars"), secret).await;

        let one = podnest.deploy(&app).await;
        assert_eq!(one["commit_sha"], *first);
        podnest.shows(&podnest.site, "version one").await;
        let one = text(&one["id"]);
        let inside = docker(&["exec", &one, "printenv", "SHOP_KEY"]);
        assert_eq!(inside, SECRET);
        let built = podnest.live_log(&format!("/deploys/{one}/logs"), "This version is live").await;
        assert!(built.contains("COPY . /app") && built.contains("event: end"), "{built}");
        docker(&["exec", &one, "sh", "-c", "echo hello, the key is $SHOP_KEY > /proc/1/fd/1"]);
        let log = podnest.live_log(&format!("/services/{app}/logs"), "hello, the key is ***").await;
        assert!(!log.contains(SECRET), "{log}");
        // Too far back for the last 1,000 lines, but not for somebody who asks for more.
        docker(&["exec", &one, "sh", "-c", "seq 39000 | sed 's/.*/line &./' > /proc/1/fd/1"]);
        let log = podnest.live_log(&format!("/services/{app}/logs"), "line 39000.").await;
        assert!(!log.contains("hello, the key"), "only the last lines come first");
        let more = format!("/services/{app}/logs?lines=40000");
        let log = podnest.live_log(&more, "line 39000.").await;
        assert!(log.contains("hello, the key is ***") && !log.contains(SECRET));

        // A new version, while visitors use the site.
        push("version two");
        let visitors = Visitors::start(&podnest);
        sleep(Duration::from_secs(1)).await;
        let two = podnest.deploy(&app).await;
        sleep(Duration::from_secs(2)).await;
        visitors.stop("version two").await;
        let two = text(&two["id"]);

        let other = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Other",
            "source": { "kind": "git", "repo": format!("http://{address}/my-shop/.git") },
        });
        let other = text(&podnest.post("/services", other).await["id"]);
        // Live before the visitors come: a new site replaces Caddy's whole config, which can drop a
        // request of any site (see `Caddy::apply`). This step is about the kill, not about that.
        podnest.deploy(&other).await;
        podnest.shows(&podnest.site.replace(SITE_HOST, OTHER_HOST), "version two").await;

        // Podnest is killed in the middle of a build, while another deploy waits. The site stays,
        // and both deploys go on by themselves.
        // The folder's name is new each time, so the step does not come from the cache.
        let step = format!("\nRUN sleep 6 # {}\n", folder.path().display());
        let slow = SITE.replacen('\n', &step, 1);
        commit(&code, &[("Dockerfile", &slow), ("www/index.html", "version three")]);
        let visitors = Visitors::start(&podnest);
        let three = podnest.start_deploy(&app).await;
        let waits = podnest.start_deploy(&other).await;
        while podnest.get(&format!("/deploys/{three}")).await["state"] != "building" {
            sleep(Duration::from_millis(50)).await;
        }
        sleep(Duration::from_secs(2)).await;
        podnest.kill();
        assert_eq!(podnest.visit().await.unwrap(), "version two");
        podnest.run().await;
        podnest.is_live(&three).await;
        podnest.is_live(&waits).await;
        sleep(Duration::from_secs(1)).await;
        visitors.stop("version three").await;

        // Back to the first one, without a build.
        let lines = podnest.log_lines().await;
        let visitors = Visitors::start(&podnest);
        let start = Instant::now();
        podnest.post(&format!("/deploys/{one}/rollback"), json!({})).await;
        while podnest.visit().await.unwrap() != "version one" {
            assert!(start.elapsed() < Duration::from_secs(15), "it took too long");
            sleep(Duration::from_millis(50)).await;
        }
        eprintln!("back after {} ms", start.elapsed().as_millis());
        sleep(Duration::from_secs(1)).await;
        visitors.stop("version one").await;
        assert_eq!(podnest.log_lines().await, lines, "something was built");

        // Podnest may go away. The sites stay.
        let line = format!("/services/{app}");
        let before = podnest.get(&line).await;
        let visitors = Visitors::start(&podnest);
        podnest.kill();
        sleep(Duration::from_secs(1)).await;
        podnest.run().await;
        sleep(Duration::from_secs(5)).await;
        visitors.stop("version one").await;
        assert_eq!(podnest.get(&line).await, before);
        assert_eq!(text(&podnest.get(&format!("/deploys/{two}")).await["state"]), "ready");
        assert_eq!(podnest.visit().await.unwrap(), "version one");

        // An old version sleeps until someone opens its own address.
        docker(&["stop", "-t", "1", &two]);
        let url = text(&podnest.get(&format!("/deploys/{two}")).await["url"]);
        let visitors = Visitors::start(&podnest);
        let (status, page, robots) = podnest.open(&url).await;
        assert_eq!((status, &*robots), (503, "noindex"), "{page}");
        assert!(page.contains("Waking up"), "{page}");
        let start = Instant::now();
        while podnest.open(&url).await != (200, "version two".into(), "noindex".into()) {
            assert!(start.elapsed() < Duration::from_secs(15), "{}", podnest.log());
            sleep(Duration::from_millis(100)).await;
        }
        eprintln!("awake after {} ms", start.elapsed().as_millis());
        sleep(Duration::from_secs(1)).await;
        visitors.stop("version one").await;
        let url = text(&podnest.get(&format!("/deploys/{one}")).await["url"]);
        assert_eq!(podnest.open(&url).await.1, "version one");
        let (status, page, _) = podnest.open("https://my-shop-aaaaaaaaaa.apps.test").await;
        assert_eq!(status, 404);
        assert!(page.contains("Nothing here"), "{page}");

        // Everything is on record, and the secret nowhere.
        let audit = podnest.get("/audit-events").await;
        let actions = audit["items"].as_array().unwrap().iter().rev();
        let actions: Vec<_> = actions.map(|event| text(&event["action"])).collect();
        let expected = [
            "setup",
            "projects.create",
            "services.create",
            "env_vars.create",
            "deploys.create",
            "deploys.create",
            "services.create",
            "deploys.create",
            "deploys.create",
            "deploys.create",
            "deploys.rollback",
        ];
        assert_eq!(actions, expected);
        assert_eq!(first_broken_record(&podnest.db).await.unwrap(), None);
        podnest.kill();
        podnest.look_for_the_secret().await;
    })
    .await;
}

struct Podnest {
    folder: PathBuf,
    database: String,
    db: Db,
    programs: Vec<Child>,
    /// Where the API is, with its version.
    api: String,
    cookie: String,
    /// A browser that knows where the site is.
    browser: Client,
    site: String,
}

impl Podnest {
    async fn start(folder: &Path, database: &str) -> Self {
        let there = Command::new("docker").args(["container", "inspect", CADDY]).output().unwrap();
        assert!(!there.status.success(), "a Podnest runs on this machine already");
        for name in ["data", "run/caddy", "caddy/data", "caddy/config"] {
            fs::create_dir_all(folder.join(name)).unwrap();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install/server");
        let versions = fs::read_to_string(root.join("versions.env")).unwrap();
        let image = versions.lines().find_map(|line| line.strip_prefix("CADDY_IMAGE=")).unwrap();
        let config = fs::read_to_string(root.join("caddy.json")).unwrap();
        let config = config.replace("@DASHBOARD_DOMAIN@", "podnest.test");
        let config = config.replace("@ISSUERS@", r#"{ "module": "internal" }"#);
        fs::write(folder.join("caddy.json"), config).unwrap();
        let mine = fs::metadata(folder).unwrap();
        let mount = |from: &str, to: &str| format!("{}:{to}", folder.join(from).display());
        Command::new("docker").args(["network", "create", "podnest"]).output().unwrap();
        #[rustfmt::skip]
        docker(&[
            "run", "-d", "--name", CADDY, "--network", "podnest",
            "--user", &format!("{}:{}", mine.uid(), mine.gid()),
            "-p", "127.0.0.1::443",
            "-v", &mount("caddy.json", "/etc/caddy/caddy.json:ro"),
            "-v", &mount("caddy/data", "/data"),
            "-v", &mount("caddy/config", "/config"),
            "-v", &mount("run/caddy", "/run/caddy"),
            image, "caddy", "run", "--config", "/etc/caddy/caddy.json", "--resume",
        ]);
        let port = docker(&["port", CADDY, "443/tcp"]);
        let site: std::net::SocketAddr = port.lines().next().unwrap().parse().unwrap();
        let browser = Client::builder()
            .no_proxy()
            .resolve(SITE_HOST, site)
            .resolve(OTHER_HOST, site)
            .danger_accept_invalid_certs(true)
            // The version of HTTP that loses requests most easily.
            .http1_only()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let mut podnest = Self {
            folder: folder.into(),
            database: database.into(),
            db: Db::connect(database).await.unwrap(),
            programs: vec![],
            api: String::new(),
            cookie: String::new(),
            browser,
            site: format!("https://{SITE_HOST}:{}/", site.port()),
        };
        podnest.run().await;
        podnest
    }

    async fn run(&mut self) {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        for mode in ["engine", "web"] {
            let log = File::options().create(true).append(true).open(self.log_file()).unwrap();
            let program = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
                .arg(mode)
                .env("PODNEST_DATA_DIR", self.folder.join("data"))
                .env("PODNEST_DATABASE_URL", &self.database)
                .env("PODNEST_WEB_ADDR", format!("0.0.0.0:{port}"))
                .env("PODNEST_ENGINE_SOCKET", self.folder.join("run/engine.sock"))
                .env("PODNEST_CADDY_SOCKET", self.folder.join("run/caddy/admin.sock"))
                .env("PODNEST_APPS_DOMAIN", "apps.test")
                .env("PODNEST_TLS", "internal")
                .stderr(log)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            self.programs.push(program);
        }
        self.api = format!("http://127.0.0.1:{port}/api/v1");
        Command::new("docker").args(["rm", "-f", WEB]).output().unwrap();
        #[rustfmt::skip]
        docker(&[
            "run", "-d", "--name", WEB, "--network", "podnest", "--network-alias", "podnest-web",
            "--add-host", "host.docker.internal:host-gateway",
            "python:3.14-alpine", "python", "-c", PASS_ON, &port.to_string(),
        ]);
        for _ in 0..100 {
            if self.browser.get(format!("{}/health", self.api)).send().await.is_ok() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("web did not start:\n{}", self.log());
    }

    /// Like a crash or a power cut.
    fn kill(&mut self) {
        for mut program in self.programs.drain(..) {
            program.kill().unwrap();
            program.wait().unwrap();
        }
    }

    fn log_file(&self) -> PathBuf {
        self.folder.join("programs.log")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.log_file()).unwrap_or_default()
    }

    async fn set_up(&mut self) {
        let owner = json!({
            "token": "a-setup-token-for-tests",
            "email": "ada@example.com",
            "name": "Ada",
            "password": "a long enough password",
        });
        let answer = self.browser.post(format!("{}/setup", self.api)).json(&owner).send().await;
        let answer = answer.unwrap();
        assert_eq!(answer.status(), StatusCode::CREATED);
        let cookie = answer.headers()["set-cookie"].to_str().unwrap();
        self.cookie = cookie.split(';').next().unwrap().to_owned();
    }

    async fn get(&self, path: &str) -> Value {
        self.answer(self.browser.get(format!("{}{path}", self.api))).await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.answer(self.browser.post(format!("{}{path}", self.api)).json(&body)).await
    }

    async fn answer(&self, request: reqwest::RequestBuilder) -> Value {
        let answer = request.header("cookie", &self.cookie).send().await.unwrap();
        let (status, url) = (answer.status(), answer.url().clone());
        let text = answer.text().await.unwrap();
        assert!(status.is_success(), "{url}: {status} {text}\n{}", self.log());
        assert!(!text.contains(SECRET), "{url}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Reads a live log until this text comes, and what follows at once.
    async fn live_log(&self, path: &str, wanted: &str) -> String {
        let request = self.browser.get(format!("{}{path}", self.api));
        let mut answer = request.header("cookie", &self.cookie).send().await.unwrap();
        assert_eq!(answer.headers()["content-type"], "text/event-stream", "{path}");
        let mut seen = String::new();
        let mut came = false;
        let wait = |came| Duration::from_secs(if came { 2 } else { 10 });
        while let Ok(Ok(Some(part))) = timeout(wait(came), answer.chunk()).await {
            seen.push_str(std::str::from_utf8(&part).unwrap());
            // Only what is new, because a log can be long.
            let new = seen.len().saturating_sub(part.len() + wanted.len());
            came |= seen.as_bytes()[new..].windows(wanted.len()).any(|at| at == wanted.as_bytes());
        }
        assert!(seen.contains(wanted), "{path}: {seen}\n{}", self.log());
        seen
    }

    /// What a visitor gets at an address of an app: status, text and the word for search engines.
    async fn open(&self, url: &str) -> (u16, String, String) {
        let site = self.site.trim_end_matches('/').rsplit_once(':').unwrap().1;
        let host = url.strip_prefix("https://").unwrap();
        let caddy = format!("127.0.0.1:{site}").parse().unwrap();
        let browser = Client::builder()
            .no_proxy()
            .resolve(host, caddy)
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let answer = browser.get(format!("{url}:{site}/")).send().await.unwrap();
        let robots = answer.headers().get("x-robots-tag").map(|robots| robots.to_str().unwrap());
        let robots = robots.unwrap_or_default().to_owned();
        (answer.status().as_u16(), answer.text().await.unwrap(), robots)
    }

    /// Deploys the newest commit and waits until it is live.
    async fn deploy(&self, app: &str) -> Value {
        let id = self.start_deploy(app).await;
        self.is_live(&id).await
    }

    async fn start_deploy(&self, app: &str) -> String {
        text(&self.post(&format!("/services/{app}/deploys"), json!({})).await["id"])
    }

    async fn is_live(&self, id: &str) -> Value {
        let line = format!("/deploys/{id}");
        let start = Instant::now();
        loop {
            let deploy = self.get(&line).await;
            let state = text(&deploy["state"]);
            if state == "ready" && deploy["live"] == true {
                eprintln!("live after {} ms", start.elapsed().as_millis());
                // The list of the sites is sent right after the change is saved.
                sleep(Duration::from_millis(500)).await;
                return deploy;
            }
            let going = ["queued", "building", "starting", "checking"].contains(&&*state);
            let in_time = start.elapsed() < Duration::from_secs(150);
            assert!(going && in_time, "{deploy}\n{}", self.log());
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn visit(&self) -> Result<String, String> {
        visit(&self.browser, &self.site).await
    }

    /// Waits for a new address, which goes to Caddy about a second later, see `Caddy::apply`.
    async fn shows(&self, site: &str, page: &str) {
        let start = Instant::now();
        loop {
            let seen = visit(&self.browser, site).await;
            if seen.as_deref() == Ok(page) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{site}: {seen:?}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn log_lines(&self) -> usize {
        build_logs::Entity::find().all(self.db.read()).await.unwrap().len()
    }

    async fn look_for_the_secret(&self) {
        assert!(!self.log().contains(SECRET), "it is in the programs' log");
        let db = self.db.read();
        let all = format!(
            "{:?}{:?}{:?}",
            audit_events::Entity::find().all(db).await.unwrap(),
            build_logs::Entity::find().all(db).await.unwrap(),
            jobs::Entity::find().all(db).await.unwrap(),
        );
        assert!(!all.contains(SECRET), "it is in the database");
        for entry in fs::read_dir(self.folder.join("data")).unwrap().flatten() {
            if entry.path().is_file() {
                let bytes = fs::read(entry.path()).unwrap();
                let found = bytes.windows(SECRET.len()).any(|part| part == SECRET.as_bytes());
                assert!(!found, "it is in {}", entry.path().display());
            }
        }
    }
}

impl Drop for Podnest {
    fn drop(&mut self) {
        for program in &mut self.programs {
            program.kill().ok();
            program.wait().ok();
        }
        let docker = |args: &[&str]| {
            let out = Command::new("docker").args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_owned).collect()
        };
        docker(&["rm", "-f", "-v", CADDY]);
        Command::new("docker").args(["rm", "-f", WEB]).output().ok();
        let apps: Vec<String> = docker(&["ps", "-aq", "--filter", "label=dev.podnest.deploy"]);
        for id in apps {
            docker(&["rm", "-f", "-v", &id]);
        }
        let images = ["images", "-q", "--filter", "reference=podnest-app/*"];
        for id in docker(&images) {
            docker(&["rmi", "-f", &id]);
        }
        let networks = ["network", "ls", "-q", "--filter", "label=dev.podnest.environment"];
        for id in docker(&networks) {
            docker(&["network", "rm", &id]);
        }
    }
}

/// People who open the site 50 times a second.
struct Visitors {
    stop: Arc<AtomicBool>,
    configs: usize,
    seen: tokio::task::JoinHandle<Vec<Result<String, String>>>,
}

impl Visitors {
    fn start(podnest: &Podnest) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, browser, site) =
            (stop.clone(), podnest.browser.clone(), podnest.site.clone());
        let seen = tokio::spawn(async move {
            let mut visits = vec![];
            let mut next = interval(Duration::from_millis(20));
            while !stopped.load(Ordering::Relaxed) {
                next.tick().await;
                let (browser, site) = (browser.clone(), site.clone());
                visits.push(tokio::spawn(async move { visit(&browser, &site).await }));
            }
            let mut seen = vec![];
            for visit in visits {
                seen.push(visit.await.unwrap());
            }
            seen
        });
        Self { stop, configs: configs(), seen }
    }

    /// Everybody got a page, and the last ones got this one.
    async fn stop(self, last: &str) {
        self.stop.store(true, Ordering::Relaxed);
        let seen = self.seen.await.unwrap();
        let failed: Vec<_> = seen.iter().filter(|page| page.is_err()).collect();
        eprintln!("{} visits, {} failed", seen.len(), failed.len());
        assert!(failed.is_empty(), "{failed:?}");
        // Each new config can cost a request, even if it did not this time.
        assert_eq!(configs(), self.configs, "Caddy got a new config meanwhile");
        assert!(seen.len() > 50, "only {} visits", seen.len());
        assert_eq!(seen.last().unwrap().as_deref(), Ok(last));
    }
}

/// How many configs Caddy has taken so far.
fn configs() -> usize {
    let out = Command::new("docker").args(["logs", CADDY]).output().unwrap();
    assert!(out.status.success());
    let log = String::from_utf8_lossy(&out.stderr);
    log.lines().filter(|line| line.contains("load complete")).count()
}

async fn visit(browser: &Client, site: &str) -> Result<String, String> {
    let answer = browser.get(site).send().await.map_err(|error| format!("{error:?}"))?;
    let status = answer.status();
    let text = answer.text().await.map_err(|error| format!("{error:?}"))?;
    if status == StatusCode::OK { Ok(text) } else { Err(format!("{status} {text}")) }
}

/// The address of this machine in its network. Nothing is sent to find it.
fn own_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a text: {value}")).to_owned()
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
