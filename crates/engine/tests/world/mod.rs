//! A small install for one test: a database, a Caddy, a Git server and one project. Everything it
//! makes in Docker is removed at the end.
#![allow(dead_code, unused_imports)]

mod names;
pub mod registry;
mod repository;

use std::{
    collections::BTreeMap,
    fs,
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    Action, Cx, LOCAL_SERVER, Outcome,
    areas::{
        deploys::{CreateDeploy, UploadDeploy, upload_file},
        env_vars::{ChangeEnvVar, CreateEnvVar},
        make_room::Rules,
        notifications::only,
        projects::CreateProject,
        services::{ChangeService, CreateService, SourceSpec},
    },
    run as act,
    testing::Team,
};
use podnest_core::{Clock, Config, Secret, SystemClock, new_id};
use podnest_db::{
    Db,
    entities::{
        build_logs, connections, deploys, domains, env_vars, environments, jobs,
        notification_targets, request_logs, services, settings,
    },
    kinds::{ConnectionKind, DeployTrigger, JobState, ScopeType, ServiceKind, SourceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::OnConflict,
    },
    values::Json,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    domains::Outside,
    host::LocalHost,
    routes::Caddy,
    servers::Places,
    work::Work,
};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, time::sleep};

pub use names::Names;
pub use repository::{SITE, commit, git, serve_git};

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

/// A builder and the name of its container.
pub struct Bench(pub String, pub Arc<Builder>);

impl Bench {
    /// One that no other test uses.
    pub fn new() -> Self {
        // A builder that was prepared by hand, for networks with their own certificate.
        let own = std::env::var("PODNEST_TEST_BUILDER").ok();
        let name = own.unwrap_or_else(|| new_id("podnest-test-buildkit"));
        let builder = Builder::new(&name, IDLE).unwrap();
        Self(name, Arc::new(builder))
    }

    fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<Bench>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        shared.upgrade().unwrap_or_else(|| {
            let bench = Arc::new(Self::new());
            *shared = Arc::downgrade(&bench);
            bench
        })
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if std::env::var("PODNEST_TEST_BUILDER").is_ok() {
            return;
        }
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
    /// Other ones to remove at the end, such as those of previews.
    pub more: Mutex<Vec<String>>,
    pub engine: Arc<Engine>,
    pub work: Work,
}

/// When the disks of servers are cleaned. The action refuses the numbers that tests need.
pub async fn make_room_rules(cx: &Cx, rules: Rules) {
    let tx = cx.db.begin_write().await.unwrap();
    let saved =
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned();
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set("make_room".into()),
        value: Set(Some(Json(json!(rules)))),
        ..Default::default()
    })
    .on_conflict(saved)
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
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
        podnest_integrations::network::allow_this_machine();
        let git = serve_git(dir.path().to_owned(), Ipv4Addr::LOCALHOST.into()).await;
        for name in ["run", "config", "data"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        start_caddy(&id, dir.path());

        let config = Config {
            // Never the default: that is the database of a Podnest installed on this machine.
            database_url: format!("sqlite://{}/podnest.db", dir.path().display()),
            data_dir: dir.path().join("podnest"),
            caddy_socket: dir.path().join("run/admin.sock"),
            engine_socket: dir.path().join("engine.sock"),
            apps_domain: Some("apps.test".into()),
            tls_internal: true,
            certificate_email: None,
            proxies: Vec::new(),
            ..Config::default()
        };
        fs::create_dir(&config.data_dir).unwrap();
        let (cx, team) = Team::new(db).await;
        // Or it starts by itself in every test on a machine with a full disk.
        make_room_rules(&cx, Rules { automatic: false, ..Rules::default() }).await;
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
        let places = (Places::default(), Outside::default());
        let (engine, work) = engine(&id, &cx, &config, &bench, places);
        Self {
            id,
            dir,
            git,
            bench,
            config,
            cx,
            team,
            environment,
            more: Mutex::default(),
            engine,
            work,
        }
    }

    /// Another engine for the same install, as after a restart.
    pub fn restart_engine(&mut self) {
        let outside = self.engine.outside.clone();
        self.see(outside);
    }

    /// Another engine, which sees this internet.
    pub fn see(&mut self, outside: Outside) {
        // The old one is gone, and its checks with it.
        self.work.kill();
        let places = (Places::default(), outside);
        (self.engine, self.work) = engine(&self.id, &self.cx, &self.config, &self.bench, places);
    }

    /// Where Caddy listens on this computer, for its port 80 or 443.
    pub fn caddy_at(&self, port: u16) -> SocketAddr {
        let there = docker(&["port", &self.caddy(), &format!("{port}/tcp")]);
        there.lines().next().unwrap().parse().unwrap()
    }

    /// As after a restart, with other places on other servers.
    pub fn restart_with(&mut self, places: Places) {
        // The old one is gone, and its checks with it.
        self.work.kill();
        let places = (places, self.engine.outside.clone());
        (self.engine, self.work) = engine(&self.id, &self.cx, &self.config, &self.bench, places);
    }

    /// The name of Caddy's container.
    pub fn caddy(&self) -> String {
        format!("{}-caddy", self.id)
    }

    /// The name of BuildKit's container. All tests of a file share it.
    pub fn buildkit(&self) -> &str {
        &self.bench.0
    }

    /// What Caddy uses now.
    pub fn caddy_config(&self) -> String {
        let out = Command::new("curl")
            .args(["-sS", "http://caddy/config/", "-H", "Host;", "--unix-socket"])
            .arg(self.dir.path().join("run/admin.sock"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// Caddy starts over with the settings it had before any site.
    pub async fn caddy_forgets(&self) {
        let caddy = Caddy::new(self.config.caddy_socket.clone()).with_container(self.caddy());
        let admin = json!({ "admin": { "listen": "unix//run/caddy/admin.sock" } });
        caddy.load(&admin).await.unwrap();
    }

    /// Changes only the database, like a switch that was interrupted.
    pub async fn set_live(&self, service: &str, deploy: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = services::ActiveModel {
            id: Set(service.into()),
            live_deploy_id: Set(Some(deploy.into())),
            ..Default::default()
        };
        services::Entity::update(row).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The ID of a new service of the kind `database`, without a container.
    pub async fn database(&self, name: &str) -> String {
        let row = services::ActiveModel {
            id: Set(new_id("svc")),
            environment_id: Set(self.environment.clone()),
            server_id: Set(LOCAL_SERVER.into()),
            kind: Set(ServiceKind::Database),
            name: Set(name.into()),
            slug: Set(name.into()),
            settings: Set(Json(json!({}))),
            ..Default::default()
        };
        let id = row.id.clone().unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        services::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    pub async fn act<A: Action>(&self, action: A) -> A::Output {
        match act(&self.cx, &self.team.owner, action).await.unwrap() {
            Outcome::Done { value, .. } => value,
            _ => panic!("it waits for approval"),
        }
    }

    /// Saves a connection to a registry. Not with the action, because that refuses the address of
    /// this machine.
    pub async fn connect(&self, address: &str, password: &str) -> String {
        self.connect_for(address, password, "").await
    }

    /// Only for images that start with this.
    pub async fn connect_for(&self, address: &str, password: &str, only_for: &str) -> String {
        let id = new_id("con");
        let settings = json!({
            "address": address, "username": registry::USERNAME, "password": password,
            "only_for": only_for,
        });
        let settings = settings.to_string();
        let sealed = self.cx.secrets.seal(settings.as_bytes(), &format!("connections:{id}"));
        let row = connections::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team.id.clone()),
            kind: Set(ConnectionKind::Registry),
            provider: Set("plain".into()),
            name: Set("Our registry".into()),
            settings_sealed: Set(sealed.unwrap().into()),
            status: Set("unchecked".into()),
        };
        let tx = self.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// An app from a new Git repository.
    pub async fn app(&self, name: &str) -> App<'_> {
        self.app_on(LOCAL_SERVER, name).await
    }

    pub async fn app_on(&self, server_id: &str, name: &str) -> App<'_> {
        let folder = self.dir.path().join(name);
        fs::create_dir(&folder).unwrap();
        git(&folder, &["init", "-q", "-b", "main"]);
        let repo = format!("http://{}/{name}/.git", self.git);
        App { folder, ..self.app_from(server_id, name, SourceKind::Git, Some(&repo)).await }
    }

    /// An app from a ready-made image.
    pub async fn image_app(&self, name: &str, image: &str) -> App<'_> {
        self.app_from(LOCAL_SERVER, name, SourceKind::Image, Some(image)).await
    }

    /// An app that gets its files from a computer.
    pub async fn upload_app(&self, name: &str) -> App<'_> {
        self.app_from(LOCAL_SERVER, name, SourceKind::Upload, None).await
    }

    /// An app from a Dockerfile that a person pasted.
    pub async fn pasted_app(&self, name: &str, dockerfile: &str) -> App<'_> {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        new.dockerfile = Some(dockerfile.into());
        let id = self.act(new).await.id;
        App { world: self, id, name: name.into(), folder: PathBuf::new() }
    }

    async fn app_from(
        &self,
        server_id: &str,
        name: &str,
        kind: SourceKind,
        repo: Option<&str>,
    ) -> App<'_> {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        let mut source = SourceSpec::of(kind);
        source.repo = repo.map(Into::into);
        new.source = Some(source);
        new.server_id = server_id.to_owned();
        let id = self.act(new).await.id;
        App { world: self, id, name: name.into(), folder: PathBuf::new() }
    }

    /// What tells why a visitor got the wrong answer, for the message of a test that fails.
    pub async fn trouble(&self) -> String {
        let caddy = self.caddy();
        let mut said = String::new();
        for deploy in deploys::Entity::find().all(self.cx.db.read()).await.unwrap() {
            let deploys::Model { id, service_id, number, state, reason, .. } = &deploy;
            let log = self.log(id).await.join("\n");
            said += &format!("deploy {number} of {service_id}: {state:?} {reason:?}\n{log}\n");
        }
        let targets = "cd /config/podnest/targets; for site in *; do to=$(cat $site); \
                       echo $site $to $(getent hosts ${to%:*}); \
                       wget -T 3 -qO /dev/null http://$to/; done";
        let inspect = "{{.Name}} {{.State.Status}} {{.State.StartedAt}} {{.State.FinishedAt}} \
                       {{range $name, $at := .NetworkSettings.Networks}}{{$name}}={{$at.IPAddress}} {{end}}";
        for command in [
            "date -u +%T.%N; uptime; df -h /".to_owned(),
            format!("docker exec {caddy} sh -c '{targets}'"),
            format!("docker inspect $(docker ps -aq) --format '{inspect}'"),
            "for id in $(docker ps -aq --filter label=dev.podnest.service); do \
             docker inspect $id --format '== {{.Name}}'; docker logs -t --tail 15 $id; done"
                .to_owned(),
            format!("docker logs --tail 60 {caddy}"),
        ] {
            let out = Command::new("sh").args(["-c", &command]).output().unwrap();
            let out = [out.stdout, out.stderr].concat();
            said += &format!("$ {command}\n{}\n", String::from_utf8_lossy(&out));
        }
        said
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

    /// The images of this service are removed with the world.
    pub fn remember_images(&self, service_id: &str) {
        fs::create_dir_all(self.dir.path().join("images").join(service_id)).unwrap();
    }

    pub async fn deploy(&self, id: &str) -> deploys::Model {
        deploys::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    pub async fn service(&self, id: &str) -> services::Model {
        services::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    /// From now on, the team has a place for messages. Nobody answers there.
    pub async fn wants_messages(&self) {
        self.wants(json!(["*"])).await;
    }

    /// From now on the messages can name a page of the dashboard, at https://podnest.test.
    pub fn has_dashboard(&mut self) {
        self.config.dashboard_domain = Some("podnest.test".into());
        self.restart_engine();
    }

    /// What a message about something in the project of this test says next to its text.
    pub fn place() -> Value {
        json!([
            { "name": "Project", "value": "My Shop" },
            { "name": "Environment", "value": "production" },
        ])
    }

    /// A place that gets the messages about these events.
    pub async fn wants(&self, events: Value) {
        let id = new_id("ntt");
        let settings = json!({ "url": "http://127.0.0.1:9" }).to_string();
        let sealed =
            self.cx.secrets.seal(settings.as_bytes(), &format!("notification_targets:{id}"));
        let tx = self.cx.db.begin_write().await.unwrap();
        notification_targets::Entity::insert(notification_targets::ActiveModel {
            id: Set(id),
            team_id: Set(self.team.id.clone()),
            provider: Set("webhook".into()),
            name: Set("Hook".into()),
            settings_sealed: Set(sealed.unwrap().into()),
            events: Set(Json(events)),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// From now on, every place for messages hears only about this app.
    pub async fn hears_only_about(&self, service_id: &str) {
        let rows = notification_targets::Entity::find().all(self.cx.db.read()).await.unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        for row in rows {
            only::save(&tx, &row.id, &[service_id.to_owned()]).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    /// The messages about deploys that failed, the oldest first. Each counts once, however often it
    /// was tried.
    pub async fn told_of_failures(&self) -> Vec<Value> {
        self.told_of("deploy.failed").await
    }

    pub async fn told_of(&self, event: &str) -> Vec<Value> {
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let jobs = jobs.all(self.cx.db.read()).await.unwrap().into_iter().map(|job| job.payload.0);
        jobs.filter(|job| job["handler"] == "notify" && job["failed_tries"] == 0)
            .map(|job| job["notice"].clone())
            .filter(|notice| notice["event"] == event)
            .collect()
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

    /// Deploys the newest commit as a push does.
    pub async fn pushed(&self, service_id: &str) -> deploys::Model {
        self.remember_images(service_id);
        let mut action = CreateDeploy::new(service_id, None);
        action.trigger = DeployTrigger::Push;
        let id = self.act(action).await.id;
        self.finish().await;
        self.deploy(&id).await
    }

    /// Automatic deploys are paused from now on. Before the first deploy it is like an import.
    pub async fn pause(&self, service_id: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .set(services::ActiveModel {
                auto_deploy_paused_at: Set(Some(self.cx.clock.now_ms())),
                ..Default::default()
            })
            .filter(services::Column::Id.eq(service_id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// The time in the tests stands still, but Caddy writes the real one into the request log.
    pub fn catch_up(&self) {
        let behind = SystemClock.now_ms() - self.cx.clock.now_ms();
        self.team.clock.advance(Duration::from_millis(behind.max(0) as u64));
    }

    /// Requests in the last minute, as the request log has them. So many of 100 are broken.
    pub async fn requests(&self, deploy: &deploys::Model, broken: i64) {
        let rows = (0..100).map(|number| request_logs::ActiveModel {
            id: Set(new_id("req")),
            service_id: Set(deploy.service_id.clone()),
            deploy_id: Set(Some(deploy.id.clone())),
            at: Set(self.cx.clock.now_ms() - number * 600),
            method: Set("GET".into()),
            path: Set("/".into()),
            status: Set(if number * 37 % 100 < broken { 500 } else { 200 }),
            duration_ms: Set(1),
            bytes: Set(1),
            country: Set(None),
        });
        let rows = request_logs::Entity::insert_many(rows);
        rows.exec_without_returning(self.cx.db.usage()).await.unwrap();
    }

    /// What a visitor gets, as the status and the text.
    pub async fn visit(&self, host: &str, path: &str) -> Result<(u16, String), reqwest::Error> {
        let answer = self.ask("GET", host, path).send().await?;
        Ok((answer.status().as_u16(), answer.text().await?))
    }

    /// The certificate that a visitor sees. `None` while there is no answer.
    pub async fn certificate(&self, host: &str) -> Option<Vec<u8>> {
        let answer = self.ask("GET", host, "/").send().await.ok()?;
        let info = answer.extensions().get::<reqwest::tls::TlsInfo>()?;
        info.peer_certificate().map(<[u8]>::to_vec)
    }

    /// A request that is not sent yet. It does not follow redirects.
    pub fn ask(&self, method: &str, host: &str, path: &str) -> reqwest::RequestBuilder {
        let (browser, site) = self.browser(host).unwrap();
        browser.request(method.parse().unwrap(), format!("{site}{path}"))
    }

    /// A browser that knows where this site is, and the start of its address.
    pub fn browser(&self, host: &str) -> Result<(reqwest::Client, String), reqwest::Error> {
        let address = self.caddy_at(443);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(host, address)
            .danger_accept_invalid_certs(true)
            .tls_info(true)
            // The version of HTTP that loses requests most easily.
            .http1_only()
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok((client, format!("https://{host}:{}", address.port())))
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
        let mut environments = std::mem::take(&mut *self.more.lock().unwrap());
        environments.push(self.environment.clone());
        for environment in environments {
            let label = format!("label=dev.podnest.environment={environment}");
            for id in list(&["ps", "-aq", "--filter", &label]) {
                let _ = run(&["rm", "-f", "-v", &id]);
            }
            for volume in list(&["volume", "ls", "-q", "--filter", &label]) {
                let _ = run(&["volume", "rm", &volume]);
            }
            let _ = run(&["network", "rm", &format!("podnest-{environment}")]);
        }
        let _ = run(&["network", "rm", &format!("{}-base", self.id)]);
        // Only the images of this world's services.
        let folders = fs::read_dir(self.dir.path().join("images")).into_iter().flatten().flatten();
        for service in folders {
            let name = format!("podnest-app/{}", service.file_name().display());
            // By name. An ID would also remove the names that other tests still use.
            for image in list(&["images", "--format", "{{.Repository}}:{{.Tag}}", &name]) {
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
    /// Its page in the dashboard of `has_dashboard`.
    pub async fn page(&self) -> String {
        let environment = environments::Entity::find_by_id(&self.world.environment);
        let environment = environment.one(self.world.cx.db.read()).await.unwrap().unwrap();
        format!("https://podnest.test/projects/{}/apps/{}", environment.project_id, self.id)
    }

    /// The address of its repository.
    pub fn repo(&self) -> String {
        format!("http://{}/{}/.git", self.world.git, self.name)
    }

    /// Saves these files as a new commit, in place of all earlier ones.
    pub fn push(&self, files: &[(&str, &str)]) -> String {
        commit(&self.folder, files)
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
        self.world.remember_images(&self.id);
        self.world.act(CreateDeploy::new(&self.id, commit)).await.id
    }

    /// Deploys this archive, as `web` does after it has received one.
    pub async fn upload(&self, archive: &[u8]) -> deploys::Model {
        let action = UploadDeploy::new(&self.id);
        let file = upload_file(&self.world.config.data_dir, &self.id, action.id());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, archive).unwrap();
        fs::create_dir_all(self.world.dir.path().join("images").join(&self.id)).unwrap();
        let id = self.world.act(action).await.id;
        self.world.finish().await;
        self.world.deploy(&id).await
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

    /// An env var that is not secret.
    pub async fn open_env(&self, name: &str, value: &str) {
        let mut new = CreateEnvVar::new(ScopeType::Service, &*self.id, name, Secret::from(value));
        new.secret = false;
        self.world.act(new).await;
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
        // `web` knows all names below the apps domain, and is not there in these tests.
        answer.map_or(true, |(status, _)| matches!(status, 404 | 502))
    }

    pub async fn live(&self) -> Option<String> {
        let row = services::Entity::find_by_id(&self.id).one(self.world.cx.db.read()).await;
        row.unwrap().unwrap().live_deploy_id
    }

    pub async fn visit(&self, path: &str) -> (u16, String) {
        self.world.visit(&format!("{}.apps.test", self.name), path).await.unwrap()
    }
}

fn engine(
    id: &str,
    cx: &Cx,
    config: &Config,
    bench: &Bench,
    (places, outside): (Places, Outside),
) -> (Arc<Engine>, Work) {
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), config));
    let caddy = Caddy::new(config.caddy_socket.clone()).with_container(format!("{id}-caddy"));
    let mut engine = Engine::new(cx.clone(), config.clone(), host, caddy, bench.1.clone());
    engine.outside = outside;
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
