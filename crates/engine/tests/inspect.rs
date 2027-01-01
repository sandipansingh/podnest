//! Containers, files and terminals with a real Docker. Everything a test makes is removed.

mod machine;
mod world;

use std::{
    path::Path,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use axum::Router;
use machine::Machine;
use podnest_actions::areas::inspect::{
    DeleteFile, FileJob, FilePath, LARGEST_FILE, MakeFolder, RenameFile, WriteFile,
};
use podnest_core::{Config, Error, Result, new_id};
use podnest_db::{
    Db,
    entities::{jobs, servers, settings, volumes},
    kinds::{JobState, ServerKind, VolumeKind},
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use podnest_engine::{
    host::{Host, LocalHost},
    inspect::{self, ContainerInfo, Entry, Files, ImageInfo},
    monitoring::Hosts,
    start,
};
use reqwest::{Client, StatusCode, Upgraded};
use serde_json::Value;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UnixStream},
    time::{sleep, timeout},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use world::{World, docker, run, runs};

const IMAGE: &str = "busybox:1.37";

struct OneServer(Arc<dyn Host>);

#[async_trait]
impl Hosts for OneServer {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        if server_id == "srv_a" { Ok(self.0.clone()) } else { Err(Error::not_found("server")) }
    }
}

/// An environment with a volume and an app that uses it.
struct Shop {
    environment: String,
    service: String,
    volume: String,
    app: String,
    at: String,
    stop: CancellationToken,
    open: TaskTracker,
    database: Arc<OnceLock<Db>>,
    folder: TempDir,
}

impl Shop {
    async fn new() -> Self {
        Self::on(Arc::new(LocalHost::new("/var/run/docker.sock".into(), &machine::config()))).await
    }

    async fn on(host: Arc<dyn Host>) -> Self {
        Self::with(host, IMAGE, &["sleep", "600"]).await
    }

    async fn with(host: Arc<dyn Host>, image: &str, command: &[&str]) -> Self {
        let (stop, open) = (CancellationToken::new(), TaskTracker::new());
        let database = Arc::new(OnceLock::new());
        let routes: Router = inspect::routes(
            Arc::new(OneServer(host)),
            database.clone(),
            open.clone(),
            stop.clone(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}/inspect/srv_a", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await });
        let shop = Self {
            environment: new_id("env"),
            service: new_id("svc"),
            volume: new_id("vol"),
            app: new_id("app"),
            at,
            stop,
            open,
            database,
            folder: tempfile::tempdir().unwrap(),
        };
        volume(&shop.volume, &shop.environment, &[]);
        let mount = format!("{}:/data", shop.volume);
        shop.start(&shop.app, &shop.service, &["-v", &mount, image], command);
        shop
    }

    fn start(&self, name: &str, service: &str, options: &[&str], command: &[&str]) {
        let labels = [
            "dev.podnest.managed=true".to_owned(),
            format!("dev.podnest.environment={}", self.environment),
            format!("dev.podnest.service={service}"),
        ];
        let mut args = vec!["run", "-d", "--name", name, "--stop-timeout", "0"];
        args.extend(labels.iter().flat_map(|label| ["--label", label]));
        args.extend(options);
        args.extend(command);
        docker(&args);
    }

    /// Runs a script as root in the app.
    fn sh(&self, script: &str) -> String {
        docker(&["exec", &self.app, "sh", "-ec", script])
    }

    async fn get(&self, what: &str, query: &[(&str, &str)]) -> (StatusCode, Vec<u8>) {
        let client = Client::builder().no_proxy().build().unwrap();
        let answer = client.get(format!("{}/{what}", self.at)).query(query).send().await.unwrap();
        (answer.status(), answer.bytes().await.unwrap().to_vec())
    }

    async fn all<T: serde::de::DeserializeOwned>(&self, what: &str) -> Vec<T> {
        let (status, body) = self.get(what, &[]).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }

    async fn files(&self, what: &str, path: &str) -> (StatusCode, Vec<u8>) {
        let (volume, environment) = (&*self.volume, &*self.environment);
        self.get(what, &[("volume", volume), ("environment_id", environment), ("path", path)]).await
    }

    async fn list(&self, path: &str) -> Vec<Entry> {
        let (status, body) = self.files("files", path).await;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        let files: Files = serde_json::from_slice(&body).unwrap();
        assert!(files.complete);
        files.items
    }

    async fn read(&self, path: &str) -> Vec<u8> {
        let (status, body) = self.files("files/content", path).await;
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        body
    }

    async fn no_file(&self, path: &str) -> StatusCode {
        self.files("files/content", path).await.0
    }

    async fn ask_terminal(
        &self,
        container: &str,
        service: &str,
        environment: &str,
    ) -> std::result::Result<Terminal, (StatusCode, String)> {
        let client = Client::builder().no_proxy().http1_only().build().unwrap();
        let query = [
            ("container", container),
            ("service_id", service),
            ("environment_id", environment),
            ("columns", "91"),
            ("rows", "33"),
        ];
        Self::upgrade(client.get(format!("{}/terminal", self.at)).query(&query)).await
    }

    /// What the owner does on the page of the server.
    async fn switch_on(&self) {
        let db = database(self.folder.path()).await;
        self.database.set(db).ok().unwrap();
    }

    /// A terminal on the server itself.
    async fn on_server(&self) -> std::result::Result<Terminal, (StatusCode, String)> {
        let client = Client::builder().no_proxy().http1_only().build().unwrap();
        let ask = client.get(format!("{}/server-terminal", self.at));
        Self::upgrade(ask.query(&[("columns", "91"), ("rows", "33")])).await
    }

    async fn upgrade(
        ask: reqwest::RequestBuilder,
    ) -> std::result::Result<Terminal, (StatusCode, String)> {
        let answer = ask.header("connection", "upgrade").header("upgrade", "tcp").send();
        let answer = answer.await.unwrap();
        if answer.status() != 101 {
            return Err((answer.status(), answer.text().await.unwrap()));
        }
        Ok(Terminal(answer.upgrade().await.unwrap(), String::new()))
    }

    async fn terminal(&self) -> Terminal {
        self.ask_terminal(&self.app, &self.service, &self.environment).await.unwrap()
    }
}

/// With one server, whose terminal is on.
async fn database(folder: &Path) -> Db {
    let db = Db::connect(&format!("sqlite://{}/podnest.db", folder.display())).await.unwrap();
    let tx = db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set("srv_a".into()),
        name: Set("A".into()),
        kind: Set(ServerKind::Local),
        roles: Set(podnest_db::values::Json(serde_json::json!([]))),
        builds_at_once: Set(1),
        status: Set("online".into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set("server_terminal:srv_a".into()),
        value: Set(Some(podnest_db::values::Json(serde_json::json!(true)))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    db
}

impl Drop for Shop {
    fn drop(&mut self) {
        self.stop.cancel();
        remove(&self.environment);
    }
}

fn volume(name: &str, environment: &str, options: &[&str]) {
    let label = format!("dev.podnest.environment={environment}");
    let mut args = vec!["volume", "create", "--label", "dev.podnest.managed=true"];
    args.extend(["--label", &label]);
    args.extend(options);
    args.push(name);
    docker(&args);
}

fn remove(environment: &str) {
    let label = format!("label=dev.podnest.environment={environment}");
    let list = docker(&["ps", "-aq", "--filter", &label]);
    let list = list.split_whitespace();
    list.for_each(|id| drop(docker(&["rm", "-f", "-v", id])));
    let list = docker(&["volume", "ls", "-q", "--filter", &label]);
    let list = list.split_whitespace();
    list.for_each(|id| drop(docker(&["volume", "rm", id])));
}

struct Terminal(Upgraded, String);

impl Terminal {
    async fn send(&mut self, kind: u8, bytes: &[u8]) {
        self.0.write_u8(kind).await.unwrap();
        self.0.write_u32(bytes.len() as u32).await.unwrap();
        self.0.write_all(bytes).await.unwrap();
        self.0.flush().await.unwrap();
    }

    async fn write(&mut self, text: &str) {
        self.send(0, text.as_bytes()).await;
    }

    /// Everything since the last call, up to this text.
    async fn until(&mut self, text: &str) -> String {
        let wait = async {
            while !self.1.contains(text) {
                let mut part = [0; 4096];
                let count = self.0.read(&mut part).await.unwrap();
                assert!(count > 0, "it ended: {}", self.1);
                self.1.push_str(&String::from_utf8_lossy(&part[..count]));
            }
        };
        let in_time = timeout(Duration::from_secs(20), wait).await;
        assert!(in_time.is_ok(), "no {text:?} in {:?}", self.1);
        std::mem::take(&mut self.1)
    }

    async fn ends(&mut self) {
        let mut rest = Vec::new();
        let end = timeout(Duration::from_secs(20), self.0.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "it stays open");
    }
}

async fn soon(what: &str, done: impl Fn() -> bool) {
    for _ in 0..100 {
        if done() {
            return;
        }
        sleep(Duration::from_millis(200)).await;
    }
    panic!("not in time: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_podnest_made_for_apps_is_listed() {
    let shop = Shop::new().await;
    let other = new_id("other");
    docker(&["run", "-d", "--name", &other, "--stop-timeout", "0", IMAGE, "sleep", "600"]);
    let part = new_id("part");
    let label = ["--label", "dev.podnest.compose=db", IMAGE];
    shop.start(&part, &shop.service, &label, &["sleep", "600"]);

    let containers: Vec<ContainerInfo> = shop.all("containers").await;
    let own = containers.iter().find(|it| it.name == shop.app).unwrap();
    assert_eq!((&own.environment_id, own.running), (&shop.environment, true));
    assert_eq!((own.service_id.as_ref(), &*own.image), (Some(&shop.service), IMAGE));
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    assert!((now - own.created_at).abs() < 120_000 && own.status.starts_with("Up"), "{own:?}");
    assert_eq!(own.compose_name, None);
    let own = containers.iter().find(|it| it.name == part).unwrap();
    assert_eq!(own.compose_name.as_deref(), Some("db"));
    assert!(!containers.iter().any(|it| it.name == other));

    let images: Vec<ImageInfo> = shop.all("images").await;
    let used: Vec<_> =
        images.iter().filter(|it| it.environments.contains_key(&shop.environment)).collect();
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].environments[&shop.environment], [IMAGE.to_owned()].into());
    assert!(used[0].names.contains(&IMAGE.to_owned()) && used[0].size_bytes > 1_000_000);

    docker(&["rm", "-f", &other, &part]);
    let elsewhere = shop.at.replace("srv_a", "srv_b");
    let client = Client::builder().no_proxy().build().unwrap();
    assert_eq!(client.get(elsewhere + "/containers").send().await.unwrap().status(), 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_listed_and_read_whatever_their_name() {
    let shop = Shop::new().await;
    assert!(shop.list("").await.is_empty());
    shop.sh(r#"cd /data; mkdir -p 'a b/c' -- -rf; printf hi > '$(reboot)'; printf new > 'one
81a4 5 1 .two'; ln -s /etc/passwd link; mkfifo pipe; printf x > .env; chmod 0 .env
        printf 'x\0\377\n' > -rf/binary; printf ü > 'a b/c/ü'"#);
    let list = shop.list("").await;
    let short: Vec<_> = list.iter().map(|it| (&*it.name, &*it.kind)).collect();
    for wanted in [
        ("one\n81a4 5 1 .two", "file"),
        ("-rf", "folder"),
        ("a b", "folder"),
        ("$(reboot)", "file"),
        (".env", "file"),
        ("link", "link"),
        ("pipe", "other"),
    ] {
        assert!(short.contains(&wanted), "{wanted:?} in {short:?}");
    }
    assert_eq!(list.iter().find(|it| it.name == "$(reboot)").unwrap().size_bytes, 2);
    assert_eq!(shop.read("$(reboot)").await, b"hi");
    assert_eq!(shop.read(".env").await, b"x");
    assert_eq!(shop.read("-rf/binary").await, b"x\0\xff\n");
    assert_eq!(shop.list("a b/c").await[0].name, "ü");
    assert_eq!(shop.read("a b/c/ü").await, "ü".as_bytes());

    assert_eq!(shop.no_file("nothing").await, 404);
    assert_eq!(shop.no_file("no/thing").await, 404);
    assert_eq!(shop.files("files", "nothing").await.0, 404);
    assert_eq!(shop.no_file("a b").await, 409);
    assert_eq!(shop.no_file("pipe").await, 409);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_comes_whole_and_leaves_no_helper() {
    let shop = Shop::new().await;
    shop.sh("head -c 30000000 /dev/urandom > /data/big");
    let content = shop.read("big").await;
    assert_eq!(content.len(), 30_000_000);
    let sum = |bytes: &[u8]| {
        bytes.iter().fold(0_u64, |sum, byte| sum.wrapping_mul(31).wrapping_add(u64::from(*byte)))
    };
    let copy = tempfile::tempdir().unwrap();
    let copy = copy.path().join("big");
    docker(&["cp", &format!("{}:/data/big", shop.app), copy.to_str().unwrap()]);
    assert_eq!(sum(&content), sum(&std::fs::read(&copy).unwrap()));
    let filter = format!("volume={}", shop.volume);
    let users = || docker(&["ps", "-aq", "--filter", &filter]).lines().count();
    soon("the helper is gone", || users() == 1).await;
    // The volume with its files stays.
    assert_eq!(shop.sh("stat -c %s /data/big"), "30000000");
}

#[tokio::test(flavor = "multi_thread")]
async fn links_lead_nowhere() {
    let shop = Shop::new().await;
    shop.sh("cd /data; echo secret > /etc/mine; mkdir in; echo ok > in/file; ln -s / root
         ln -s /etc etc; ln -s /etc/passwd passwd; ln -s ../../../../etc up; ln -s in short
         ln -s /volume/in full; ln -s loop loop; ln -s /proc/1/root proc");
    for folder in ["root", "etc", "up", "loop", "proc", "root/etc", "up/ssl"] {
        let (status, body) = shop.files("files", folder).await;
        assert!([404, 409].contains(&status.as_u16()), "{folder}: {status} {body:?}");
        assert!(!shop.no_file(&format!("{folder}/passwd")).await.is_success());
    }
    for file in ["passwd", "root/etc/passwd", "etc/passwd", "proc/etc/passwd"] {
        assert!(!shop.no_file(file).await.is_success(), "{file}");
    }
    // A link that stays inside is fine.
    assert_eq!(shop.list("short").await[0].name, "file");
    assert_eq!(shop.read("short/file").await, b"ok\n");
    for wrong in ["..", "/etc/passwd", "in/../../etc/passwd", "."] {
        assert_eq!(shop.files("files", wrong).await.0, 400, "{wrong}");
        assert_eq!(shop.no_file(wrong).await, 400, "{wrong}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_swapped_all_the_time_gives_nothing_away() {
    let shop = Shop::new().await;
    shop.sh("cd /data; mkdir real; echo mine > real/passwd; cp -r real here; ln -s /etc bad");
    docker(&[
        "exec",
        "-d",
        &shop.app,
        "sh",
        "-c",
        "cd /data; while :; do mv here a; mv bad here; mv here bad; mv a here; done",
    ]);
    let client = Client::builder().no_proxy().build().unwrap();
    let query = [
        ("volume", &shop.volume),
        ("environment_id", &shop.environment),
        ("path", &"here/passwd".into()),
    ];
    let (mut asked, mut read) = (0, 0);
    let start = Instant::now();
    // On a slow machine the right folder can be missed many times in a row.
    while asked < 40 || (read == 0 && start.elapsed() < Duration::from_secs(120)) {
        asked += 1;
        let ask = client.get(format!("{}/files/content", shop.at)).query(&query);
        let mut answer = ask.send().await.unwrap();
        let mut body = Vec::new();
        // It is cut off if the folder was swapped after the first look.
        while let Ok(Some(part)) = answer.chunk().await {
            body.extend(part);
        }
        if answer.status().is_success() && !body.is_empty() {
            assert_eq!(body, b"mine\n");
            read += 1;
        }
    }
    assert!(read > 0, "the right file was never read, so this shows nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn volumes_of_others_are_not_there() {
    let shop = Shop::new().await;
    let other = new_id("env");
    let (foreign, plain, folder) = (new_id("vol"), new_id("vol"), new_id("vol"));
    volume(&foreign, &other, &[]);
    docker(&["volume", "create", &plain]);
    // One that is really a folder of the server.
    volume(&folder, &shop.environment, &["-o", "type=none", "-o", "o=bind", "-o", "device=/etc"]);
    for name in [&foreign, &plain, &folder] {
        let query = [("volume", &**name), ("environment_id", &shop.environment), ("path", "")];
        assert_eq!(shop.get("files", &query).await.0, 404, "{name}");
        assert_eq!(shop.get("files/content", &query).await.0, 400, "{name}");
    }
    for name in ["/etc", "../x", &new_id("vol")] {
        let query = [("volume", name), ("environment_id", &shop.environment), ("path", "")];
        let status = shop.get("files", &query).await.0;
        assert!(!status.is_success(), "{name}");
    }
    remove(&other);
    docker(&["volume", "rm", &plain]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_goes_into_a_volume_without_filling_the_memory() {
    const SIZE: usize = 300 * 1024 * 1024;
    let shop = Shop::new().await;
    shop.sh("mkdir /data/own; chown 33:44 /data/own; echo old > /data/own/film");
    let send = async |path: &str, size: usize, sent: usize| {
        let at = shop.at.strip_prefix("http://").unwrap();
        let (host, at) = at.split_once('/').unwrap();
        let mut way = TcpStream::connect(host).await.unwrap();
        let head = format!(
            "PUT /{at}/files/content?volume={}&environment_id={}&path={path}&size_bytes={size} \
             HTTP/1.1\r\nHost: x\r\nContent-Length: {size}\r\n\r\n",
            shop.volume, shop.environment
        );
        way.write_all(head.as_bytes()).await.unwrap();
        let part = vec![7; 64 * 1024];
        let mut left = sent;
        while left > 0 {
            let now = left.min(part.len());
            way.write_all(&part[..now]).await.unwrap();
            left -= now;
        }
        if sent < size {
            return String::new();
        }
        let mut answer = vec![0; 4096];
        let count = way.read(&mut answer).await.unwrap();
        String::from_utf8_lossy(&answer[..count]).into_owned()
    };
    let memory = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
        most.trim().trim_end_matches(" kB").parse::<usize>().unwrap() / 1024
    };
    let before = memory();
    let answer = send("own/film", SIZE, SIZE).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let more = memory() - before;
    // Other tests in this program take some at the same time.
    assert!(more < 200, "{more} MB more");
    let seen = shop.sh("cd /data/own; stat -c '%s %u:%g' film; tr -d '\\007' < film | wc -c");
    assert_eq!(seen, format!("{SIZE} 0:0\n0"));

    // One that breaks off changes nothing and leaves nothing.
    send("own/film", 1_000_000, 300_000).await;
    send("own/other", 1_000_000, 300_000).await;
    let begun = || shop.sh("ls -A /data/own | wc -l") == "1";
    sleep(Duration::from_secs(1)).await;
    soon("the half files are gone", begun).await;
    assert_eq!(shop.sh("stat -c %s /data/own/film"), SIZE.to_string());
    let answer = send("nothing/x", 3, 3).await;
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
}

#[test]
fn files_are_written_and_deleted_by_jobs() {
    run(async {
        let world = World::new().await;
        let app = world.image_app("shop", IMAGE).await;
        let volume_id = new_id("vol");
        let tx = world.cx.db.begin_write().await.unwrap();
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(volume_id.clone()),
            service_id: Set(app.id.clone()),
            name: Set("data".to_owned()),
            mount_path: Set("/data".to_owned()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        volume(&volume_id, &world.environment, &[]);
        let mount = format!("{volume_id}:/data");
        let sh = |script: &str| docker(&["run", "--rm", "-v", &mount, IMAGE, "sh", "-ec", script]);
        sh("cd /data; mkdir own; chown 33:44 own; echo old > own/file; chown 55:66 own/file
            chmod 4750 own/file; ln -s /etc/passwd link; ln -s /tmp out; mkdir keep; echo x > keep/x
            ln -s ../keep own/keep; mkfifo pipe");

        let change = async |path: &str, content: Option<&[u8]>| {
            let path = FilePath::parse(path).unwrap();
            let (service_id, volume_id) = (app.id.clone(), volume_id.clone());
            let job = if let Some(content) = content {
                use base64::{Engine, prelude::BASE64_STANDARD};
                let content = BASE64_STANDARD.encode(content).into();
                world.act(WriteFile::new(service_id, volume_id, path, content)).await.job_id
            } else {
                world.act(DeleteFile { service_id, volume_id, path }).await.job_id
            };
            world.finish().await;
            let job = jobs::Entity::find_by_id(job).one(world.cx.db.read()).await.unwrap().unwrap();
            assert!(job.payload.0.get("content_sealed").is_none_or(Value::is_null));
            match job.state {
                JobState::Done => Ok(()),
                _ => Err(job.error.unwrap_or_default()),
            }
        };

        change("own/file", Some(b"new\0\xff")).await.unwrap();
        assert_eq!(sh("cd /data/own; stat -c '%u:%g %a' file; wc -c < file"), "55:66 750\n5");
        change("own/$(x) -y", Some(b"")).await.unwrap();
        assert_eq!(sh("cd /data/own; stat -c '%u:%g %a %s' '$(x) -y'"), "33:44 644 0");
        let large = vec![7; LARGEST_FILE];
        change("large", Some(&large)).await.unwrap();
        assert_eq!(sh("stat -c %s /data/large"), LARGEST_FILE.to_string());
        // Nothing else is left behind.
        assert_eq!(sh("ls -A /data/own | wc -l"), "3");

        for path in ["link", "out/x", "keep", "pipe", "nothing/x", "large/x"] {
            let error = change(path, Some(b"bad")).await.unwrap_err();
            assert!(!error.is_empty() && !error.contains("bad"), "{path}: {error}");
        }
        assert_eq!(sh("ls -A /data | wc -l"), "6");

        let (service, volume) = (&app.id, &volume_id);
        let result = async |job: FileJob| {
            world.finish().await;
            let job = jobs::Entity::find_by_id(job.job_id).one(world.cx.db.read()).await;
            let job = job.unwrap().unwrap();
            if job.state == JobState::Done { Ok(()) } else { Err(job.error.unwrap_or_default()) }
        };
        let make = async |path: &str| {
            let (service_id, volume_id) = (service.clone(), volume.clone());
            let path = FilePath::parse(path).unwrap();
            result(world.act(MakeFolder { service_id, volume_id, path }).await).await
        };
        let rename = async |path: &str, name: &str| {
            let (service_id, volume_id) = (service.clone(), volume.clone());
            let (path, name) = (FilePath::parse(path).unwrap(), name.to_owned());
            result(world.act(RenameFile { service_id, volume_id, path, name }).await).await
        };
        make("own/new $(x)").await.unwrap();
        assert_eq!(sh("cd /data/own; stat -c '%u:%g %a' 'new $(x)'"), "33:44 755");
        let there = "There is already something with this name.";
        for path in ["own/file", "own/new $(x)", "link"] {
            assert_eq!(make(path).await.unwrap_err(), there, "{path}");
        }
        for path in ["nothing/x", "out/x", "large/x"] {
            make(path).await.unwrap_err();
        }
        rename("own/new $(x)", "-rf").await.unwrap();
        rename("own/file", "a b").await.unwrap();
        assert_eq!(sh("cd /data/own; stat -c '%u:%g %a' './a b'; wc -c < './a b'"), "55:66 750\n5");
        // Also not into a folder with that name.
        for name in ["-rf", "keep", "$(x) -y"] {
            assert_eq!(rename("own/a b", name).await.unwrap_err(), there, "{name}");
        }
        rename("own/nothing", "x").await.unwrap_err();
        rename("out/hostname", "x").await.unwrap_err();
        rename("own/a b", "file").await.unwrap();
        change("own/-rf", None).await.unwrap();
        assert_eq!(sh("ls -A /data/own | wc -l"), "3");

        // Deleting a link leaves what it leads to.
        change("own/keep", None).await.unwrap();
        assert_eq!(sh("cat /data/keep/x"), "x");
        change("own", None).await.unwrap();
        change("link", None).await.unwrap();
        assert_eq!(sh("ls /data"), "keep\nlarge\nout\npipe");
        for path in ["nothing", "out/hostname"] {
            change(path, None).await.unwrap_err();
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_shows_each_letter_and_knows_its_size() {
    let shop = Shop::new().await;
    let mut terminal = shop.terminal().await;
    terminal.until("# ").await;
    // Without the end of a line.
    terminal.write("ec").await;
    terminal.until("ec").await;
    terminal.write("ho $((40+2))x; stty size; echo $TERM\n").await;
    let shown = terminal.until("xterm-256color").await;
    assert!(shown.contains("42x") && shown.contains("33 91"), "{shown}");
    terminal.send(1, &[0, 120, 0, 40]).await;
    sleep(Duration::from_millis(300)).await;
    terminal.write("stty size\n").await;
    terminal.until("40 120").await;
    // Ctrl+C reaches the program, not the terminal.
    terminal.write("sleep 500\n").await;
    sleep(Duration::from_millis(300)).await;
    terminal.write("\x03").await;
    terminal.write("echo st$((1))ll here\n").await;
    terminal.until("st1ll here").await;
    terminal.write("exit\n").await;
    terminal.ends().await;
    assert_eq!(runs(&shop.app), Some(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_ran_in_a_terminal_ends_with_it() {
    for stopped in [false, true] {
        let shop = Shop::new().await;
        let mut terminal = shop.terminal().await;
        terminal.until("# ").await;
        terminal.write("(trap '' HUP; sleep 4321) &\nsleep 1234\n").await;
        terminal.until("sleep 1234").await;
        let left = || shop.sh("ps -o args").lines().filter(|it| it.contains("sleep ")).count();
        soon("both run", || left() >= 3).await;
        if stopped {
            shop.stop.cancel();
            terminal.ends().await;
        } else {
            drop(terminal);
        }
        // Only the app's own is left, and no shell.
        soon("they end", || {
            let all = shop.sh("ps -o args");
            !all.contains("4321") && !all.contains("1234") && !all.contains("exec bash")
        })
        .await;
        assert_eq!(runs(&shop.app), Some(true));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_does_not_notice_a_terminal_that_breaks_off() {
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &machine::config()));
    let options = ["-c", "log_min_messages=log"];
    let shop = Shop::new().await;
    let database = new_id("app");
    shop.start(
        &database,
        &shop.service,
        &["-e", "POSTGRES_PASSWORD=x", "postgres:17-alpine"],
        &options,
    );
    let ready = ["pg_isready", "-h", "127.0.0.1", "-U", "postgres"].map(String::from);
    for _ in 0..100 {
        if host.exec(&database, &ready).await.is_ok_and(|output| output.exit_code == 0) {
            break;
        }
        sleep(Duration::from_millis(300)).await;
    }
    let ask = shop.ask_terminal(&database, &shop.service, &shop.environment).await;
    let mut terminal = ask.unwrap();
    terminal.write("(trap '' HUP; sleep 4321) &\npsql -U postgres\n").await;
    terminal.until("postgres=# ").await;
    drop(terminal);
    let left = || docker(&["exec", &database, "ps", "-o", "args"]);
    soon("they end", || !left().contains("4321") && !left().contains("psql")).await;
    sleep(Duration::from_secs(1)).await;
    let out = std::process::Command::new("docker").args(["logs", &database]).output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(!log.contains("reinitializing") && !log.contains("untracked child"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_opens_only_in_the_right_container() {
    let shop = Shop::new().await;
    let neighbour = Shop::new().await;
    let refused = async |container: &str, service: &str, environment: &str| {
        shop.ask_terminal(container, service, environment).await.err().unwrap().0.as_u16()
    };
    let (service, environment) = (&*shop.service, &*shop.environment);
    assert_eq!(refused(&neighbour.app, service, environment).await, 404);
    assert_eq!(refused(&shop.app, &neighbour.service, environment).await, 404);
    assert_eq!(refused(&shop.app, service, &neighbour.environment).await, 404);
    assert_eq!(refused("nothing", service, environment).await, 404);
    let plain = new_id("plain");
    docker(&["run", "-d", "--name", &plain, "--stop-timeout", "0", IMAGE, "sleep", "600"]);
    assert_eq!(refused(&plain, service, environment).await, 404);
    docker(&["rm", "-f", &plain]);

    let stopped = new_id("app");
    shop.start(&stopped, service, &[IMAGE], &["true"]);
    soon("it ends", || runs(&stopped) == Some(false)).await;
    assert_eq!(refused(&stopped, service, environment).await, 409);
    let (bare, image) = (new_id("app"), new_id("podnest-test-no-shell"));
    let folder = tempfile::tempdir().unwrap();
    let file = format!(
        "FROM {IMAGE} AS it\nFROM scratch\nCOPY --from=it /lib /lib\nCOPY --from=it /lib /lib64\nCOPY --from=it /bin/busybox /sleep\n"
    );
    std::fs::write(folder.path().join("Dockerfile"), file).unwrap();
    docker(&["build", "-q", "-t", &image, folder.path().to_str().unwrap()]);
    shop.start(&bare, service, &[&image], &["/sleep", "600"]);
    let error = shop.ask_terminal(&bare, service, environment).await.err().unwrap();
    assert!(error.0 == 409 && error.1.contains("no shell"), "{error:?}");
    docker(&["rm", "-f", &bare]);
    docker(&["rmi", &image]);
    // Not a request for a terminal.
    let query =
        [("container", &*shop.app), ("service_id", service), ("environment_id", environment)];
    assert!(!shop.get("terminal", &query).await.0.is_success());
}

#[tokio::test(flavor = "multi_thread")]
async fn all_of_it_works_over_ssh() {
    let machine = Machine::start(&[]).await;
    let shop = Shop::on(Arc::new(machine.host("root").await)).await;
    shop.sh("echo hello > /data/file; ln -s /etc/passwd /data/link");
    let containers: Vec<ContainerInfo> = shop.all("containers").await;
    assert!(containers.iter().any(|it| it.name == shop.app));
    assert_eq!(shop.list("").await.len(), 2);
    assert_eq!(shop.read("file").await, b"hello\n");
    assert_eq!(shop.no_file("link").await, 409);
    let mut terminal = shop.terminal().await;
    terminal.until("# ").await;
    terminal.write("echo $((40+2))x; sleep 1234\n").await;
    terminal.until("42x").await;
    drop(terminal);
    soon("it ends", || !shop.sh("ps -o args").contains("1234")).await;
}

/// The app decides what `sh` is in its container.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_never_stops_talking_does_not_fill_the_memory() {
    let shop = Shop::new().await;
    shop.sh("rm /bin/sh; printf '#!/bin/yes\n' > /bin/sh; chmod +x /bin/sh");
    let memory = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS")).unwrap().to_owned();
        line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
    };
    let before = memory();
    let ask = shop.ask_terminal(&shop.app, &shop.service, &shop.environment);
    let answer = timeout(Duration::from_secs(10), ask).await;
    let grown = memory().saturating_sub(before);
    assert!(grown < 100, "{grown} MB more after 10 seconds");
    assert!(answer.expect("it goes on").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_whose_program_does_not_read_ends_too() {
    let shop = Shop::new().await;
    let mut terminal = shop.terminal().await;
    terminal.until("# ").await;
    terminal.write("stty raw -echo; echo rea$((1))dy; sleep 1234\n").await;
    terminal.until("rea1dy").await;
    let much = async {
        for _ in 0..400 {
            terminal.send(0, &[b'x'; 64 * 1024]).await;
        }
    };
    timeout(Duration::from_secs(5), much).await.ok();
    drop(terminal);
    // `web` closes it, but what was typed is still waiting.
    sleep(Duration::from_secs(25)).await;
    soon("it ends", || !shop.sh("ps -o args").contains("sleep 1234")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_downloads_do_not_block_the_files_of_others() {
    let shop = Shop::new().await;
    shop.sh("head -c 30000000 /dev/zero > /data/big");
    let client = Client::builder().no_proxy().build().unwrap();
    let query =
        [("volume", &shop.volume), ("environment_id", &shop.environment), ("path", &"big".into())];
    let mut open = Vec::new();
    for _ in 0..8 {
        let ask = client.get(format!("{}/files/content", shop.at)).query(&query).send();
        if let Ok(answer) = timeout(Duration::from_secs(10), ask).await {
            open.push(answer.unwrap());
        }
    }
    // One environment gets only a part of the room.
    assert_eq!(open.iter().filter(|answer| answer.status() == 429).count(), 5);
    let other = Shop::new().await;
    // Both ask the same engine.
    let query = [("volume", &other.volume), ("environment_id", &other.environment)];
    let ask = client.get(format!("{}/files", shop.at)).query(&query).send();
    let answer = timeout(Duration::from_secs(15), ask).await.expect("the other one waits");
    assert_eq!(answer.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_on_a_server_over_ssh() {
    let machine = Machine::start(&[]).await;
    let all = "cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' '";
    let runs = |what: &str| docker(&["exec", &machine.name, "sh", "-c", all]).contains(what);
    let shop = Shop::on(Arc::new(machine.host("deploy").await)).await;
    // The word of `web` is not enough: engine must know that it is on.
    assert_eq!(shop.on_server().await.err().unwrap().0, 409);
    shop.switch_on().await;
    let mut terminal = shop.on_server().await.unwrap();
    terminal.write("stty size; id -un; echo $TERM\n").await;
    let text = terminal.until("xterm-256color").await;
    assert!(text.contains("33 91") && text.contains("deploy"), "{text}");
    terminal.send(1, &[0, 120, 0, 40]).await;
    terminal.write("sleep 1; stty size\n").await;
    terminal.until("40 120").await;
    terminal.write("exit\n").await;
    terminal.ends().await;

    // The person leaves while something runs.
    let mut terminal = shop.on_server().await.unwrap();
    terminal.write("echo $((40+2))x; sleep 1234\n").await;
    terminal.until("42x").await;
    soon("it runs", || runs("sleep 1234")).await;
    drop(terminal);
    soon("it ends", || !runs("sleep 1234")).await;

    // Somebody who does not read must not hold up the apps of this server.
    let mut busy = shop.on_server().await.unwrap();
    busy.write("yes\n").await;
    sleep(Duration::from_secs(2)).await;
    let list = timeout(Duration::from_secs(10), shop.all::<ContainerInfo>("containers")).await;
    assert!(list.expect("it waits").iter().any(|it| it.name == shop.app));
    drop(busy);

    // Somebody switches it off.
    let db = shop.database.get().unwrap();
    let tx = db.begin_write().await.unwrap();
    settings::Entity::delete_many().exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let refused = shop.on_server().await.err().unwrap();
    assert!(refused.0 == 409 && refused.1.contains("switched off"), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_says_why_it_has_no_terminal() {
    let machine = Machine::start(&["PermitTTY=no"]).await;
    let shop = Shop::on(Arc::new(machine.host("root").await)).await;
    shop.switch_on().await;
    let error = shop.on_server().await.err().unwrap();
    assert!(error.0 == 409 && error.1.contains("does not allow a terminal"), "{error:?}");
}

async fn a_server_that_no_container_reaches_says_so() {
    let host = LocalHost::new("/var/run/docker.sock".into(), &machine::config());
    // No process has this number, so stepping into it fails as on a machine that forbids it.
    let shop = Shop::on(Arc::new(host.with_first_process(4_194_305))).await;
    shop.switch_on().await;
    let error = shop.on_server().await.err().unwrap();
    assert!(error.0 == 409 && error.1.contains("Use SSH instead"), "{error:?}");
    assert!(error.1.contains("nsenter: can't open '/proc/4194305/"), "{error:?}");
    let list = || docker(&["ps", "-aq", "--filter", "label=dev.podnest.task=terminal"]);
    // Docker removes it by itself, in its own time.
    soon("the container goes", || list().trim().is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn a_terminal_on_podnests_own_server() {
    // Not a test of its own, because both count the containers that are left.
    a_server_that_no_container_reaches_says_so().await;
    // It plays the server. The shell steps into its first process.
    let server = new_id("podnest-test-own");
    docker(&["run", "-d", "--name", &server, "debian:12", "sleep", "600"]);
    let first = docker(&["inspect", "-f", "{{.State.Pid}}", &server]).trim().parse().unwrap();
    let host = LocalHost::new("/var/run/docker.sock".into(), &machine::config());
    let host = Arc::new(host.with_first_process(first));
    let shop = Shop::on(host.clone()).await;
    assert_eq!(shop.on_server().await.err().unwrap().0, 409);
    shop.switch_on().await;
    let left = || {
        let list = docker(&["ps", "-aq", "--filter", "label=dev.podnest.task=terminal"]);
        list.split_whitespace().count()
    };
    let all = "cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' '";
    let runs = |what: &str| docker(&["exec", &server, "sh", "-c", all]).contains(what);

    let mut terminal = shop.on_server().await.unwrap();
    terminal.until("# ").await;
    terminal.write("stty size; hostname; echo $0 $HOME $TERM $(tty) e$((40+2))d\n").await;
    let text = terminal.until("e42d").await;
    let name = docker(&["exec", &server, "hostname"]);
    assert!(text.contains("33 91") && text.contains(name.trim()), "{text}");
    assert!(text.contains("bash /root xterm-256color /dev/pts/"), "{text}");
    terminal.send(1, &[0, 120, 0, 40]).await;
    terminal.write("sleep 1; stty size\n").await;
    terminal.until("40 120").await;
    assert_eq!(left(), 1);
    terminal.write("exit\n").await;
    terminal.ends().await;
    soon("the container goes", || left() == 0).await;

    // The person leaves while something runs, also in the background.
    let mut terminal = shop.on_server().await.unwrap();
    terminal.until("# ").await;
    terminal.write("nohup sleep 4321 & echo $((40+2))x; sleep 1234\n").await;
    terminal.until("42x").await;
    soon("it runs", || runs("sleep 4321") && runs("sleep 1234")).await;
    drop(terminal);
    soon("it ends", || !runs("sleep 4321") && !runs("sleep 1234")).await;
    soon("the container goes", || left() == 0).await;

    // `web` leaves at any moment while it opens.
    for wait in [0, 20, 60, 120, 200, 300, 450, 700] {
        timeout(Duration::from_millis(wait), shop.on_server()).await.ok();
    }
    timeout(Duration::from_secs(20), async {
        while !shop.open.is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("nothing stays open");
    assert_eq!(left(), 0);

    // Lost ones of an engine that crashed. Scheduled jobs go on, and so does an open terminal.
    let mut terminal = shop.on_server().await.unwrap();
    terminal.until("# ").await;
    let label = |task: &str| format!("dev.podnest.task={task}");
    let (lost, job) = (new_id("podnest-test-own"), new_id("podnest-test-own"));
    docker(&["run", "-d", "--name", &lost, "--label", &label("terminal"), IMAGE, "sleep", "600"]);
    docker(&["create", "--label", &label("terminal"), IMAGE]);
    docker(&["run", "-d", "--name", &job, "--label", &label("job"), IMAGE, "sleep", "600"]);
    assert_eq!(left(), 3);
    timeout(Duration::from_secs(5), inspect::end_lost_shells(&*host)).await.ok();
    assert_eq!(left(), 1);
    docker(&["rm", "-f", &job]);
    terminal.write("echo $((40+2))x\n").await;
    terminal.until("42x").await;
    drop(terminal);

    // Podnest stops.
    let mut terminal = shop.on_server().await.unwrap();
    terminal.until("# ").await;
    terminal.write("echo $((40+2))x; sleep 1234\n").await;
    terminal.until("42x").await;
    shop.stop.cancel();
    terminal.ends().await;
    soon("the container goes", || left() == 0).await;

    // The whole engine stops, and only when the shell is gone.
    let folder = tempfile::tempdir().unwrap();
    drop(database(folder.path()).await);
    let config = Config {
        data_dir: folder.path().into(),
        database_url: format!("sqlite://{}/podnest.db", folder.path().display()),
        engine_socket: folder.path().join("engine.sock"),
        ..machine::config()
    };
    let (socket, stop) = (config.engine_socket.clone(), CancellationToken::new());
    let token = stop.clone();
    let engine = tokio::spawn(async move {
        let look: start::Look = Arc::new(|_| Box::pin(async { Ok(()) }));
        start::run(&config, host.clone(), Arc::new(OneServer(host)), look, token).await
    });
    let ask = "GET /inspect/srv_a/server-terminal?columns=80&rows=24 HTTP/1.1\r\nHost: engine\r\n\
               Connection: upgrade\r\nUpgrade: tcp\r\n\r\n";
    let mut person = timeout(Duration::from_secs(20), async {
        loop {
            sleep(Duration::from_millis(100)).await;
            // Until the socket and the database are there.
            let Ok(mut person) = UnixStream::connect(&socket).await else { continue };
            person.write_all(ask.as_bytes()).await.unwrap();
            let mut answer = [0; 12];
            person.read_exact(&mut answer).await.unwrap();
            if &answer == b"HTTP/1.1 101" {
                break person;
            }
        }
    })
    .await
    .expect("a terminal");
    assert_eq!(left(), 1);
    stop.cancel();
    timeout(Duration::from_secs(15), engine).await.unwrap().unwrap().unwrap();
    assert_eq!(left(), 0, "it outlives engine");
    person.read_to_end(&mut Vec::new()).await.ok();
    docker(&["rm", "-f", &server]);
}
