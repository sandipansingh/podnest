//! A small install for one test: a database, a Caddy, a Git server and one project. Everything it
//! makes in Docker is removed at the end.
#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    Action, Cx, LOCAL_SERVER, Outcome,
    areas::{
        deploys::CreateDeploy,
        env_vars::{ChangeEnvVar, CreateEnvVar},
        projects::CreateProject,
        services::{ChangeService, CreateService, SourceSpec},
    },
    run as act,
    testing::Team,
};
use podnest_core::{Config, Secret, new_id};
use podnest_db::{
    Db,
    entities::{build_logs, deploys, domains, env_vars, environments, jobs, services},
    kinds::{JobState, ScopeType, ServiceKind, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    values::Json,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::Caddy,
    servers::Places,
    work::Work,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    time::sleep,
};

/// The shared builder's connections and timers live in one runtime, so all tests use it.
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().unwrap());

pub fn run(test: impl Future<Output = ()>) {
    RUNTIME.block_on(test);
}

pub fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Whether a container runs. `None` if there is none.
pub fn runs(container: &str) -> Option<bool> {
    let args = ["inspect", "-f", "{{.State.Running}}", container];
    let out = Command::new("docker").args(args).output().unwrap();
    out.status.success().then(|| out.stdout.starts_with(b"true"))
}

struct Bench(String, Arc<Builder>);

impl Bench {
    fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<Bench>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        shared.upgrade().unwrap_or_else(|| {
            let name = new_id("podnest-test-buildkit");
            let builder = Builder::new(&name, IDLE).unwrap();
            let bench = Arc::new(Self(name, Arc::new(builder)));
            *shared = Arc::downgrade(&bench);
            bench
        })
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "-v", &self.0]).output();
        let _ = Command::new("docker").args(["volume", "rm", &self.0]).output();
    }
}

pub struct World {
    id: String,
    dir: tempfile::TempDir,
    git: String,
    bench: Arc<Bench>,
    pub config: Config,
    pub cx: Cx,
    pub team: Team,
    pub environment: String,
    pub engine: Arc<Engine>,
    pub work: Work,
}

impl World {
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}/podnest.db", dir.path().display());
        Self::with_database(dir, Db::connect(&url).await.unwrap()).await
    }

    pub async fn on(db: Db) -> Self {
        Self::with_database(tempfile::tempdir().unwrap(), db).await
    }

    async fn with_database(dir: tempfile::TempDir, db: Db) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let id = format!("dw{}x{count}", std::process::id());
        let git = serve_git(dir.path().to_owned()).await;
        for name in ["run", "config", "data"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        start_caddy(&id, dir.path());

        let config = Config {
            data_dir: dir.path().join("podnest"),
            caddy_socket: dir.path().join("run/admin.sock"),
            apps_domain: Some("apps.test".into()),
            tls_internal: true,
            ..Config::default()
        };
        fs::create_dir(&config.data_dir).unwrap();
        let (cx, team) = Team::new(db).await;
        let project = CreateProject::new(&team.id, "My Shop");
        let Outcome::Done { value: output, .. } = act(&cx, &team.owner, project).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(output.id))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let bench = Bench::shared();
        let (engine, work) = engine(&id, &cx, &config, &bench, Places::default());
        Self { id, dir, git, bench, config, cx, team, environment, engine, work }
    }

    /// Another engine for the same install, as after a restart.
    pub fn restart_engine(&mut self) {
        self.restart_with(Places::default());
    }

    /// As after a restart, with other places on other servers.
    pub fn restart_with(&mut self, places: Places) {
        (self.engine, self.work) = engine(&self.id, &self.cx, &self.config, &self.bench, places);
    }

    pub async fn act<A: Action>(&self, action: A) -> A::Output {
        match act(&self.cx, &self.team.owner, action).await.unwrap() {
            Outcome::Done { value, .. } => value,
            _ => panic!("it waits for approval"),
        }
    }

    /// An app from a new Git repository.
    pub async fn app(&self, name: &str) -> App<'_> {
        self.app_on(LOCAL_SERVER, name).await
    }

    pub async fn app_on(&self, server_id: &str, name: &str) -> App<'_> {
        let folder = self.dir.path().join(name);
        fs::create_dir(&folder).unwrap();
        git(&folder, &["init", "-q", "-b", "main"]);
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(format!("http://{}/{name}/.git", self.git));
        new.source = Some(source);
        new.server_id = server_id.to_owned();
        let id = self.act(new).await.id;
        App { world: self, id, name: name.into(), folder }
    }

    /// Works until no job is left that is due.
    pub async fn finish(&self) {
        let start = Instant::now();
        loop {
            self.work.look().await.unwrap();
            let open = jobs::Entity::find()
                .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
                .filter(jobs::Column::RunAt.lte(self.cx.clock.now_ms()))
                .all(self.cx.db.read())
                .await
                .unwrap();
            if open.is_empty() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(150), "still open: {open:?}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn deploy(&self, id: &str) -> deploys::Model {
        deploys::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    pub async fn log(&self, deploy_id: &str) -> Vec<String> {
        build_logs::Entity::find()
            .filter(build_logs::Column::DeployId.eq(deploy_id))
            .order_by_asc(build_logs::Column::Sequence)
            .all(self.cx.db.read())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.line)
            .collect()
    }

    /// What a visitor gets, as the status and the text.
    pub async fn visit(&self, host: &str, path: &str) -> Result<(u16, String), reqwest::Error> {
        let answer = self.ask(host, path).await?;
        Ok((answer.status().as_u16(), answer.text().await?))
    }

    /// The certificate that a visitor sees. `None` while there is no answer.
    pub async fn certificate(&self, host: &str) -> Option<Vec<u8>> {
        let answer = self.ask(host, "/").await.ok()?;
        let info = answer.extensions().get::<reqwest::tls::TlsInfo>()?;
        info.peer_certificate().map(<[u8]>::to_vec)
    }

    /// The name of Caddy's container.
    pub fn caddy(&self) -> String {
        format!("{}-caddy", self.id)
    }

    async fn ask(&self, host: &str, path: &str) -> Result<reqwest::Response, reqwest::Error> {
        let port = docker(&["port", &self.caddy(), "443/tcp"]);
        let address = port.lines().next().unwrap().parse().unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve(host, address)
            .danger_accept_invalid_certs(true)
            .tls_info(true)
            .timeout(Duration::from_secs(10))
            .build()?;
        client.get(format!("https://{host}:{}{path}", address.port())).send().await
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let run = |args: &[&str]| Command::new("docker").args(args).output();
        let list = |args: &[&str]| -> Vec<String> {
            let out = run(args).map(|out| out.stdout).unwrap_or_default();
            String::from_utf8_lossy(&out).split_whitespace().map(str::to_owned).collect()
        };
        let _ = run(&["rm", "-f", "-v", &format!("{}-caddy", self.id)]);
        let label = format!("label=dev.podnest.environment={}", self.environment);
        for id in list(&["ps", "-aq", "--filter", &label]) {
            let _ = run(&["rm", "-f", "-v", &id]);
        }
        let _ = run(&["network", "rm", &format!("podnest-{}", self.environment)]);
        let _ = run(&["network", "rm", &format!("{}-base", self.id)]);
        // Only the images of this world's services.
        let folders = fs::read_dir(self.dir.path().join("images")).into_iter().flatten().flatten();
        for service in folders {
            let name = format!("podnest-app/{}", service.file_name().display());
            for image in list(&["images", "-q", &name]) {
                let _ = run(&["rmi", "-f", &image]);
            }
        }
    }
}

pub struct App<'a> {
    world: &'a World,
    pub id: String,
    name: String,
    pub folder: PathBuf,
}

impl App<'_> {
    /// Saves these files as a new commit, in place of all earlier ones.
    pub fn push(&self, files: &[(&str, &str)]) -> String {
        for entry in fs::read_dir(&self.folder).unwrap().flatten() {
            if entry.file_name() != ".git" {
                let path = entry.path();
                if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
                    .unwrap();
            }
        }
        for (name, text) in files {
            let path = self.folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(&self.folder, &["add", "-A"]);
        git(&self.folder, &["commit", "-q", "--allow-empty", "-m", "a change"]);
        git(&self.folder, &["rev-parse", "HEAD"])
    }

    /// A site that shows this text.
    pub fn push_text(&self, text: &str) -> String {
        self.push(&[("Dockerfile", SITE), ("www/index.html", text)])
    }

    /// Asks for a deploy of the newest commit. It runs with the next `finish`.
    pub async fn queue(&self) -> String {
        self.queue_commit(None).await
    }

    async fn queue_commit(&self, commit: Option<String>) -> String {
        // The images are removed with the world.
        fs::create_dir_all(self.world.dir.path().join("images").join(&self.id)).unwrap();
        self.world.act(CreateDeploy::new(&self.id, commit)).await.id
    }

    pub async fn deploy_commit(&self, commit: &str) -> deploys::Model {
        let id = self.queue_commit(Some(commit.into())).await;
        self.world.finish().await;
        self.world.deploy(&id).await
    }

    pub async fn deploy(&self) -> deploys::Model {
        let id = self.queue().await;
        self.world.finish().await;
        self.world.deploy(&id).await
    }

    pub async fn set(&self, name: &str, value: Value) {
        let mut change = ChangeService::new(&self.id);
        change.settings = BTreeMap::from([(name.to_owned(), value)]);
        self.world.act(change).await;
    }

    pub async fn env(&self, name: &str, value: &str) {
        let scope = (ScopeType::Service, self.id.as_str());
        self.world.act(CreateEnvVar::new(scope.0, scope.1, name, Secret::from(value))).await;
    }

    pub async fn change_env(&self, name: &str, value: &str) {
        let row = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.eq(&self.id))
            .filter(env_vars::Column::Name.eq(name))
            .one(self.world.cx.db.read())
            .await
            .unwrap();
        let mut change = ChangeEnvVar::new(row.unwrap().id);
        change.value = Some(Secret::from(value));
        self.world.act(change).await;
    }

    /// An own domain that passed its check.
    pub async fn domain(&self, host: &str) {
        let tx = self.world.cx.db.begin_write().await.unwrap();
        let row = domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(self.id.clone()),
            host: Set(host.into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("active".into()),
            ..Default::default()
        };
        domains::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Whether the address leads nowhere.
    pub async fn visit_error(&self) -> bool {
        let answer = self.world.visit(&format!("{}.apps.test", self.name), "/").await;
        answer.map_or(true, |(status, _)| status == 404)
    }

    pub async fn live(&self) -> Option<String> {
        let row = services::Entity::find_by_id(&self.id).one(self.world.cx.db.read()).await;
        row.unwrap().unwrap().live_deploy_id
    }

    pub async fn visit(&self, path: &str) -> (u16, String) {
        self.world.visit(&format!("{}.apps.test", self.name), path).await.unwrap()
    }
}

/// Listens on `PORT`.
pub const SITE: &str = "FROM busybox:1.37\nCOPY . /app\nCMD exec httpd -f -p $PORT -h /app/www\n";

fn engine(
    id: &str,
    cx: &Cx,
    config: &Config,
    bench: &Bench,
    places: Places,
) -> (Arc<Engine>, Work) {
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), config));
    let caddy = Caddy::new(config.caddy_socket.clone()).with_container(format!("{id}-caddy"));
    let engine = Engine::new(cx.clone(), config.clone(), host, caddy, bench.1.clone());
    let engine = Arc::new(engine.with_places(places));
    (engine.clone(), Work::new(engine))
}

fn start_caddy(id: &str, dir: &Path) {
    let config = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"}}"#;
    fs::write(dir.join("caddy.json"), config).unwrap();
    let network = format!("{id}-base");
    docker(&["network", "create", &network]);
    let owner = dir.metadata().unwrap();
    let mount = |from: &str, to: &str| format!("{}:{to}", dir.join(from).display());
    docker(&[
        "run",
        "-d",
        "--name",
        &format!("{id}-caddy"),
        "--network",
        &network,
        "--user",
        &format!("{}:{}", owner.uid(), owner.gid()),
        "-p",
        "127.0.0.1::443",
        "-v",
        &mount("run", "/run/caddy"),
        "-v",
        &mount("config", "/config"),
        "-v",
        &mount("data", "/data"),
        "-v",
        &mount("caddy.json", "/etc/caddy/caddy.json:ro"),
        "caddy:2.11.9-alpine",
        "caddy",
        "run",
        "--config",
        "/etc/caddy/caddy.json",
        "--resume",
    ]);
    for _ in 0..100 {
        if dir.join("run/admin.sock").exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("Caddy did not start");
}

pub fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Serves every repository in a folder over HTTP, with the program that Git ships for this.
async fn serve_git(root: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer_git(stream, root.clone()));
        }
    });
    address
}

async fn answer_git(stream: TcpStream, root: PathBuf) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    let mut parts = line.split(' ').map(str::to_owned);
    let (method, target) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        let Some((name, value)) = line.trim_end().split_once(": ") else { break };
        headers.insert(name.to_lowercase(), value.to_owned());
    }
    let header = |name: &str| headers.get(name).cloned().unwrap_or_default();
    let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
    stream.read_exact(&mut body).await?;
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let mut backend = tokio::process::Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", method)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    backend.stdin.take().unwrap().write_all(&body).await?;
    let out = backend.wait_with_output().await?.stdout;
    stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n").await?;
    stream.write_all(&out).await
}
