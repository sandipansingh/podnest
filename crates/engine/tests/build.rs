//! Real builds. They need Docker, and pull small images from Docker Hub.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Seek,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use base64::{Engine, prelude::BASE64_STANDARD};
use flate2::{Compression, write::GzEncoder};
use futures_util::stream::BoxStream;
use podnest_core::{ContainerSpec, Error, LogLine, Result, Secret, new_id};
use podnest_engine::{
    build::{
        BuildRequest, Builder, Built, IDLE, Method, differ, fetch, fetch_with, history, is_on,
        newest, says_skip, tags, unpack,
    },
    host::{BoxRead, ContainerState, ContainerUsage, DiskSpace, ExecOutput, Host, ServerUsage},
};
use podnest_integrations::network::{Reach, allow_this_machine};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

const GB: u64 = 1024 * 1024 * 1024;

/// All tests share one runtime, because the shared builder's connections and timers live in it.
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().unwrap());

fn run(test: impl Future<Output = ()>) {
    RUNTIME.block_on(test);
}

fn docker(args: &[&str]) -> Output {
    Command::new("docker").args(args).output().unwrap()
}

/// The output of a docker command that has to work.
fn docker_ok(args: &[&str]) -> Vec<u8> {
    let out = docker(args);
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

fn docker_text(args: &[&str]) -> String {
    String::from_utf8(docker_ok(args)).unwrap().trim().to_owned()
}

/// Stands in for `LocalHost`. A build uses only these two methods.
struct TestHost {
    free_bytes: u64,
}

#[async_trait]
impl Host for TestHost {
    async fn load_image(&self, mut tar: BoxRead) -> Result<String> {
        let mut load = tokio::process::Command::new("docker")
            .args(["load", "-q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = load.stdin.take().unwrap();
        tokio::io::copy(&mut tar, &mut stdin).await?;
        drop(stdin);
        let out = load.wait_with_output().await?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        // Another line can come first, such as when the name moves to this image.
        let name = text.lines().find_map(|line| line.strip_prefix("Loaded image: "));
        let name = name.unwrap_or_else(|| panic!("{text}")).trim();
        Ok(docker_text(&["image", "inspect", "-f", "{{.Id}}", name]))
    }

    async fn disk(&self) -> Result<DiskSpace> {
        Ok(DiskSpace { total_bytes: 100 * GB, free_bytes: self.free_bytes })
    }

    async fn ensure_network(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn start(&self, _: &ContainerSpec) -> Result<String> {
        unimplemented!()
    }
    async fn stop(&self, _: &str, _: Duration) -> Result<()> {
        unimplemented!()
    }
    async fn remove(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn state(&self, _: &str) -> Result<Option<ContainerState>> {
        unimplemented!()
    }
    async fn list(&self) -> Result<Vec<ContainerState>> {
        unimplemented!()
    }
    async fn logs(&self, _: &str, _: i64, _: bool) -> Result<BoxStream<'static, Result<LogLine>>> {
        unimplemented!()
    }
    async fn exec(&self, _: &str, _: &[String]) -> Result<ExecOutput> {
        unimplemented!()
    }
    async fn exec_stream(&self, _: &str, _: &[String], _: Option<BoxRead>) -> Result<BoxRead> {
        unimplemented!()
    }
    async fn pull_image(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn remove_image(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn usage(&self) -> Result<Vec<ContainerUsage>> {
        unimplemented!()
    }
    async fn server_usage(&self) -> Result<ServerUsage> {
        unimplemented!()
    }
    async fn remove_volume(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
}

/// A builder of its own for a test, removed with everything it made.
struct Bench {
    name: String,
    builder: Builder,
    images: Mutex<Vec<String>>,
}

impl Bench {
    fn new(idle: Duration) -> Self {
        let name = new_id("podnest-test-buildkit");
        Self { builder: Builder::new(&name, idle).unwrap(), name, images: Mutex::default() }
    }

    /// The one that most tests share, so that each image is pulled once.
    fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<Bench>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        shared.upgrade().unwrap_or_else(|| {
            let bench = Arc::new(Self::new(IDLE));
            *shared = Arc::downgrade(&bench);
            bench
        })
    }

    fn request(&self, source: &Path, method: Method) -> BuildRequest {
        let image = format!("podnest-test/{}:1", new_id("app"));
        self.images.lock().unwrap().push(image.clone());
        BuildRequest {
            source: source.to_owned(),
            root_dir: String::new(),
            method,
            args: BTreeMap::new(),
            env: BTreeMap::new(),
            open: None,
            facts: BTreeMap::new(),
            no_cache: false,
            login: None,
            bases: vec![],
            image,
            memory_mb: 2048,
        }
    }

    async fn build(&self, request: &BuildRequest) -> (Result<Built>, Vec<LogLine>) {
        let (log, mut lines) = mpsc::channel(16);
        let host = TestHost { free_bytes: 50 * GB };
        let collect = async {
            let mut all = vec![];
            while let Some(line) = lines.recv().await {
                all.push(line);
            }
            all
        };
        tokio::join!(self.builder.build(&host, request, log, CancellationToken::new()), collect)
    }

    async fn build_ok(&self, request: &BuildRequest) -> Built {
        let (built, log) = self.build(request).await;
        built.unwrap_or_else(|error| panic!("{error}\n{}", text(&log)))
    }

    fn running(&self) -> bool {
        docker_text(&["inspect", "-f", "{{.State.Running}}", &self.name]) == "true"
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        docker(&["rm", "-f", "-v", &self.name]);
        docker(&["volume", "rm", &self.name]);
        for image in self.images.lock().unwrap().iter() {
            docker(&["rmi", "-f", image]);
        }
    }
}

/// A running container that answers HTTP on this machine.
struct Site {
    id: String,
    address: String,
}

impl Site {
    fn start(image: &str, port: u16) -> Self {
        let id = docker_text(&[
            "run",
            "-d",
            "-e",
            &format!("PORT={port}"),
            "-p",
            &format!("127.0.0.1::{port}"),
            image,
        ]);
        let address = docker_text(&["port", &id, &format!("{port}/tcp")]);
        Self { id, address: address.lines().next().unwrap().to_owned() }
    }

    async fn get(&self, path: &str) -> std::io::Result<String> {
        let mut stream = TcpStream::connect(&self.address).await?;
        stream
            .write_all(format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes())
            .await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        if answer.is_empty() { Err(std::io::ErrorKind::UnexpectedEof.into()) } else { Ok(answer) }
    }

    /// The first answer, once the app has started.
    async fn wait(&self) -> String {
        self.answer().await.unwrap_or_else(|error| panic!("{error}"))
    }

    /// Like a real deploy, it goes on asking while the server says 5xx: nginx can be up before PHP.
    async fn answer(&self) -> Result<String, String> {
        let mut last = None;
        for _ in 0..100 {
            if let Ok(answer) = self.get("/").await {
                if !answer.split(' ').nth(1).is_some_and(|status| status.starts_with('5')) {
                    return Ok(answer);
                }
                last = Some(answer);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if let Some(answer) = last {
            return Ok(answer);
        }
        let log = docker(&["logs", &self.id]);
        Err(format!(
            "no answer: {}{}",
            String::from_utf8_lossy(&log.stdout),
            String::from_utf8_lossy(&log.stderr)
        ))
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        docker(&["rm", "-f", "-v", &self.id]);
    }
}

fn app(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/apps").join(name)
}

fn with_dockerfile(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Dockerfile"), text).unwrap();
    dir
}

fn text(log: &[LogLine]) -> String {
    log.iter().map(|line| format!("{}: {}\n", line.source, line.text)).collect()
}

const VALUES: [(&str, &str); 4] = [("A", "a\nb"), ("B", "it's \"$HOME\""), ("C", "🎉"), ("D", "")];

fn values() -> BTreeMap<String, Secret> {
    VALUES.iter().map(|(name, value)| (name.to_string(), Secret::from(*value))).collect()
}

fn message(result: Result<Built>) -> String {
    result.unwrap_err().public_message()
}

#[test]
fn builds_a_dockerfile() {
    run(async {
        let bench = Bench::shared();
        let request = bench.request(&app("dockerfile"), Method::Auto);
        let (built, log) = bench.build(&request).await;
        let built = built.unwrap();
        assert_eq!(built.port, Some(8000));
        assert!(built.size_bytes > 100_000, "{}", built.size_bytes);
        assert_eq!(
            built.image_id,
            docker_text(&["image", "inspect", "-f", "{{.Id}}", &request.image])
        );
        assert!(text(&log).contains("COPY index.html"), "{}", text(&log));
        assert!(Site::start(&request.image, 8000).wait().await.ends_with("hello\n"));
    });
}

#[test]
fn builds_an_app_in_a_folder_of_the_repository() {
    run(async {
        let bench = Bench::shared();
        let mut request =
            bench.request(&app(""), Method::Dockerfile { path: "Dockerfile".into(), stage: None });
        request.root_dir = "/dockerfile/".into();
        bench.build_ok(&request).await;
    });
}

/// What `podnest up` does: the folder arrives as a gzipped tar instead of from Git.
#[test]
fn builds_an_uploaded_folder() {
    run(async {
        let zip = GzEncoder::new(tempfile::tempfile().unwrap(), Compression::default());
        let mut tar = tar::Builder::new(zip);
        tar.append_dir_all("", app("dockerfile")).unwrap();
        let mut archive = tar.into_inner().unwrap().finish().unwrap();
        archive.rewind().unwrap();
        let source = tempfile::tempdir().unwrap();
        unpack(archive, source.path()).await.unwrap();

        let bench = Bench::shared();
        let request = bench.request(source.path(), Method::Auto);
        bench.build_ok(&request).await;
        assert!(Site::start(&request.image, 8000).wait().await.ends_with("hello\n"));
    });
}

#[test]
fn builds_a_static_site() {
    run(async {
        let bench = Bench::shared();
        let files = |single_page| Method::Static { dir: "static".into(), single_page };
        let request = bench.request(&app(""), files(false));
        let built = bench.build_ok(&request).await;
        assert_eq!(built.port, Some(8080));
        // Any port works, because the service may set its own.
        let site = Site::start(&request.image, 9000);
        assert!(site.wait().await.ends_with("hello\n"));
        assert!(site.get("/about").await.unwrap().ends_with("about\n"));
        for hidden in ["/.env", "/.dockerignore", "/missing"] {
            let answer = site.get(hidden).await.unwrap();
            assert!(answer.starts_with("HTTP/1.0 404"), "{hidden}: {answer}");
        }

        let request = bench.request(&app(""), files(true));
        bench.build_ok(&request).await;
        let site = Site::start(&request.image, 9000);
        assert!(site.wait().await.ends_with("hello\n"));
        for (page, text) in [("/about", "about\n"), ("/users/7", "hello\n")] {
            let answer = site.get(page).await.unwrap();
            assert!(answer.starts_with("HTTP/1.0 200") && answer.ends_with(text), "{answer}");
        }
        assert!(site.get("/.env").await.unwrap().starts_with("HTTP/1.0 404"));
    });
}

#[test]
#[ignore = "downloads a lot from ghcr.io"]
fn builds_node_without_a_dockerfile() {
    run(async {
        let (bench, _registry) = railpack_bench(&[app("node")]).await;
        let mut request = bench.request(&app("node"), Method::Auto);
        request.env = values();
        bench.build_ok(&request).await;
        answers_with_values(&Site::start(&request.image, 8080).wait().await);
    });
}

fn answers_with_values(answer: &str) {
    let (_, json) = answer.split_once("hello ").unwrap_or_else(|| panic!("{answer}"));
    let expected: BTreeMap<&str, &str> = VALUES.into();
    assert_eq!(json, serde_json::to_string(&expected).unwrap());
}

#[test]
fn build_values_arrive_unchanged() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile(
            "FROM busybox:1.37\n\
             RUN --mount=type=secret,id=A --mount=type=secret,id=B --mount=type=secret,id=C \
             --mount=type=secret,id=D mkdir /out && cp /run/secrets/* /out/\n\
             RUN --mount=type=secret,id=B,env=B printf %s \"$B\" > /out/from_env\n",
        );
        let mut request = bench.request(source.path(), Method::Auto);
        request.env = values();
        bench.build_ok(&request).await;
        let read = |file: &str| {
            docker_ok(&["run", "--rm", &request.image, "cat", &format!("/out/{file}")])
        };
        for (name, value) in VALUES {
            assert_eq!(read(name), value.as_bytes(), "{name}");
        }
        assert_eq!(read("from_env"), VALUES[1].1.as_bytes());
    });
}

#[test]
fn a_changed_value_is_not_taken_from_the_cache() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile(
            "FROM busybox:1.37\nRUN --mount=type=secret,id=KEY cp /run/secrets/KEY /key\n",
        );
        let mut request = bench.request(source.path(), Method::Auto);
        for value in ["first", "second", "second"] {
            request.env.insert("KEY".into(), Secret::from(value));
            bench.build_ok(&request).await;
            let key = docker_text(&["run", "--rm", &request.image, "cat", "/key"]);
            assert_eq!(key, value);
        }
    });
}

#[test]
fn a_build_stops_at_the_chosen_stage() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile(
            "FROM busybox:1.37 AS web\nCMD echo web\nFROM web AS worker\nCMD echo worker\n",
        );
        let mut request = bench.request(source.path(), Method::Auto);
        for (stage, says) in [(Some("web"), "web"), (None, "worker"), (Some("other"), "")] {
            let stage = stage.map(str::to_owned);
            request.method = Method::Dockerfile { path: "Dockerfile".into(), stage };
            match bench.build(&request).await.0 {
                Ok(_) => assert_eq!(docker_text(&["run", "--rm", &request.image]), says),
                Err(error) => {
                    assert!(says.is_empty() && error.to_string().contains("other"), "{error}");
                }
            }
        }
    });
}

#[test]
fn a_build_without_the_cache_makes_everything_again() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile(
            "FROM busybox:1.37\nRUN cat /proc/sys/kernel/random/uuid >/made\n\
             RUN --mount=type=cache,target=/kept echo x >>/kept/all && cat /kept/all >/cached\n\
             CMD cat /made /cached\n",
        );
        let mut request = bench.request(source.path(), Method::Auto);
        let mut made = vec![];
        for no_cache in [false, false, true, false] {
            request.no_cache = no_cache;
            bench.build(&request).await.0.unwrap();
            made.push(docker_text(&["run", "--rm", &request.image]));
        }
        assert_eq!(made[0], made[1]);
        assert_ne!(made[1], made[2]);
        // The builds after it do not go back to the old layers.
        assert_eq!(made[2], made[3]);
        assert!(made[2].ends_with("\nx"), "{made:?}");
    });
}

#[test]
fn a_change_that_keeps_the_size_is_built() {
    run(async {
        let bench = Bench::shared();
        for page in ["one", "two"] {
            let source = with_dockerfile("FROM busybox:1.37\nCOPY page /page\nCMD cat /page\n");
            fs::write(source.path().join("page"), page).unwrap();
            let request = bench.request(source.path(), Method::Auto);
            bench.build(&request).await.0.unwrap();
            assert_eq!(docker_text(&["run", "--rm", &request.image]), page);
        }
    });
}

#[test]
fn secrets_are_not_in_the_image() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile(
            "FROM busybox:1.37\n\
             RUN --mount=type=secret,id=KEY,env=KEY test ${#KEY} = 15 && \
             echo \"the key is $KEY\" && echo in-the-image > /marker\n",
        );
        let mut request = bench.request(source.path(), Method::Auto);
        request.env.insert("KEY".into(), Secret::from("hunter2-hunter2"));
        let (built, log) = bench.build(&request).await;
        built.unwrap();
        assert!(text(&log).contains("the key is ***"), "{}", text(&log));
        assert!(!text(&log).contains("hunter2-hunter2"));

        // Unpacked, so that no compressed layer can hide it.
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("image.tar");
        docker_ok(&["save", "-o", tar.to_str().unwrap(), &request.image]);
        let find = |what: &str| {
            let script = "mkdir x && tar -xf image.tar -C x && for f in $(find x -type f); do \
                          gzip -dcf $f; done | grep -c -a -- \"$1\"; rm -r x";
            let out = Command::new("sh")
                .args(["-c", script, "sh", what])
                .current_dir(dir.path())
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        assert_ne!(find("in-the-image"), "0");
        assert_eq!(find("hunter2-hunter2"), "0");
        let history = docker_text(&["history", "--no-trunc", &request.image]);
        assert!(!history.contains("hunter2-hunter2"));
    });
}

/// Railpack from start to end without ghcr.io: the app names its own base images, and a local
/// `railpack` program is put into an image that takes the place of Railpack's.
#[test]
#[ignore = "needs a railpack program: PODNEST_TEST_RAILPACK=<path to a static build of it>"]
fn builds_with_a_local_railpack() {
    run(async {
        let program = std::env::var("PODNEST_TEST_RAILPACK").unwrap();
        let mut bench = Bench::new(IDLE);
        // First, because the container is made for one image of Railpack.
        let image = "localhost:5000/railpack:test";
        bench.builder.railpack_image = image.into();
        bench.build_ok(&bench.request(&app("dockerfile"), Method::Auto)).await;

        let _registry = Registry::beside(&bench);
        let dir = with_dockerfile(
            "FROM node:22-slim\nCOPY railpack /railpack\nENTRYPOINT [\"/railpack\", \"frontend\"]\n",
        );
        fs::copy(program, dir.path().join("railpack")).unwrap();
        push(&bench, dir.path(), image);
        // Docker needs it too: Railpack reads the app's files in a container before the build.
        docker_ok(&["build", "-q", "-t", image, dir.path().to_str().unwrap()]);
        bench.images.lock().unwrap().push(image.into());

        let mut request = bench.request(&app("own-steps"), Method::Auto);
        request.env = values();
        let built = bench.build_ok(&request).await;
        assert_eq!(built.port, None);
        answers_with_values(&Site::start(&request.image, 8080).wait().await);

        // A new value is used, although nothing else changed.
        request.env.insert("A".into(), "changed".into());
        bench.build_ok(&request).await;
        assert!(Site::start(&request.image, 8080).wait().await.contains("changed"));

        // Railpack's own words reach the person when it cannot help.
        let empty = tempfile::tempdir().unwrap();
        let (built, log) = bench.build(&bench.request(empty.path(), Method::Railpack)).await;
        assert!(message(built).contains("Railpack"), "{}", text(&log));
        assert!(log.len() > 1, "{}", text(&log));
    });
}

/// A registry inside the network of a builder's BuildKit, which reaches it as `localhost:5000`.
struct Registry {
    _container: Site,
}

impl Registry {
    fn beside(bench: &Bench) -> Self {
        let network = format!("container:{}", bench.name);
        let id = docker_text(&["run", "-d", "--network", &network, "registry:3"]);
        Self { _container: Site { id, address: String::new() } }
    }
}

/// Builds the Dockerfile in `folder` in the builder's BuildKit and pushes it to its `Registry`.
fn push(bench: &Bench, folder: &Path, image: &str) {
    let inside = format!("/{}", new_id("push"));
    docker_ok(&["cp", folder.to_str().unwrap(), &format!("{}:{inside}", bench.name)]);
    docker_ok(&[
        "exec",
        &bench.name,
        "buildctl",
        "build",
        "--frontend=dockerfile.v0",
        &format!("--local=context={inside}"),
        &format!("--local=dockerfile={inside}"),
        &format!("--output=type=image,name={image},push=true"),
    ]);
}

/// A builder of its own that can build `apps` with Railpack.
async fn railpack_bench(apps: &[PathBuf]) -> (Bench, Option<Registry>) {
    let Some((bench, registry)) = bench_with_certificates().await else {
        return (Bench::new(Duration::from_secs(60 * 60)), None);
    };
    let certificates = std::env::var("SSL_CERT_FILE").unwrap();
    let mut images = BTreeSet::new();
    for app in apps {
        let plan = docker_text(&[
            "run",
            "--rm",
            "--entrypoint=/railpack",
            "-v",
            &format!("{}:/app:ro", app.display()),
            "-v",
            &format!("{certificates}:/etc/ssl/certs/ca-certificates.crt:ro"),
            &bench.builder.railpack_image,
            "plan",
            "/app",
        ]);
        find_images(&serde_json::from_str(&plan).unwrap(), &mut images);
    }
    for image in images {
        let path = match image.strip_prefix("ghcr.io/") {
            Some(path) => path.to_owned(),
            None if image.contains('/') => image.clone(),
            None => format!("library/{image}"),
        };
        push_with_certificates(&bench, &image, &format!("localhost:5000/{path}"));
    }
    (bench, Some(registry))
}

/// With `SSL_CERT_FILE`, as on a machine whose network has its own certificate, the steps of a
/// build need that certificate as well, and Podnest cannot give it to them. So the test puts it
/// into the images that builds start from, and BuildKit gets those from a registry of the test.
/// Nothing without `SSL_CERT_FILE`.
async fn bench_with_certificates() -> Option<(Bench, Registry)> {
    std::env::var_os("SSL_CERT_FILE").filter(|path| !path.is_empty())?;
    let bench = Bench::new(Duration::from_secs(60 * 60));
    bench.build_ok(&bench.request(&app("dockerfile"), Method::Auto)).await;
    let own = docker_text(&["exec", &bench.name, "cat", "/etc/buildkit/buildkitd.toml"]);
    let mirrors = "[registry.\"ghcr.io\"]\nmirrors = [\"localhost:5000\"]\n\
         [registry.\"docker.io\"]\nmirrors = [\"localhost:5000\"]\n\
         [registry.\"localhost:5000\"]\nhttp = true\n";
    let config = tempfile::NamedTempFile::new().unwrap();
    fs::write(config.path(), format!("{own}\n{mirrors}")).unwrap();
    let to = format!("{}:/etc/buildkit/buildkitd.toml", bench.name);
    docker_ok(&["cp", config.path().to_str().unwrap(), &to]);
    docker_ok(&["restart", &bench.name]);
    docker_ok(&["exec", &bench.name, "buildctl", "--wait", "debug", "workers"]);
    let registry = Registry::beside(&bench);
    Some((bench, registry))
}

/// Pushes a copy of `image` that trusts the certificates in `SSL_CERT_FILE`.
fn push_with_certificates(bench: &Bench, image: &str, to: &str) {
    let dir = with_dockerfile(&format!(
        "FROM {image}\n\
         COPY own.crt /etc/ssl/certs/ca-certificates.crt\n\
         COPY own.crt /usr/local/share/ca-certificates/own.crt\n\
         COPY npmrc /root/.npmrc\n"
    ));
    fs::copy(std::env::var("SSL_CERT_FILE").unwrap(), dir.path().join("own.crt")).unwrap();
    // Node brings its own list of certificates and does not look at the system's.
    fs::write(dir.path().join("npmrc"), "cafile=/etc/ssl/certs/ca-certificates.crt\n").unwrap();
    push(bench, dir.path(), to);
}

/// Every `"image"` in one of Railpack's plans.
fn find_images(plan: &serde_json::Value, found: &mut BTreeSet<String>) {
    match plan {
        serde_json::Value::Object(fields) => {
            found.extend(fields.get("image").and_then(|image| image.as_str()).map(String::from));
            fields.values().for_each(|value| find_images(value, found));
        }
        serde_json::Value::Array(values) => values.iter().for_each(|v| find_images(v, found)),
        _ => {}
    }
}

/// One app of each kind that Podnest promises to deploy with no settings changed.
/// `PODNEST_TEST_SAMPLES="go vite"` builds only some.
#[test]
#[ignore = "downloads several GB from ghcr.io and Docker Hub"]
fn builds_the_sample_apps_without_a_dockerfile() {
    run(async {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        // The folder `dockerfile` has a page as well, so without its Dockerfile it is a static site.
        let mut names = vec!["dockerfile", "go", "nextjs", "node", "php", "python", "vite"];
        if let Ok(some) = std::env::var("PODNEST_TEST_SAMPLES") {
            names.retain(|name| some.split(' ').any(|wanted| wanted == *name));
        }
        assert!(!names.is_empty(), "no such sample app");
        let copies = tempfile::tempdir().unwrap();
        let copy = |name: &&str| {
            let copy = copies.path().join(name);
            let from = samples.join(name);
            let done = Command::new("cp").arg("-r").arg(from).arg(&copy).status().unwrap();
            assert!(done.success());
            for not_ours in ["Dockerfile", "node_modules", "dist", ".next"] {
                let path = copy.join(not_ours);
                fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path)).ok();
            }
            copy
        };
        let apps: Vec<PathBuf> = names.iter().map(copy).collect();
        let (bench, _registry) = railpack_bench(&apps).await;
        let results = futures_util::future::join_all(apps.iter().map(|app| async {
            let request = bench.request(app, Method::Auto);
            let (built, log) = bench.build(&request).await;
            built.map_err(|error| format!("{error}\n{}", text(&log)))?;
            // A port that no app would choose by itself.
            let site = Site::start(&request.image, 4321);
            let page = site.answer().await?;
            // The Vite page is drawn in the browser, so its text is in the script it loads.
            let script = page.split_once("src=\"").and_then(|(_, rest)| rest.split_once('"'));
            let all = match script {
                Some((script, _)) if app.ends_with("vite") => {
                    site.get(script).await.map_err(|error| error.to_string())?
                }
                _ => page,
            };
            if all.contains("Hello from Podnest") { Ok(()) } else { Err(all) }
        }))
        .await;
        let failed: Vec<String> = names
            .iter()
            .zip(results)
            .filter_map(|(name, result)| Some(format!("== {name}\n{}", result.err()?)))
            .collect();
        assert!(failed.is_empty(), "{} failed\n{}", failed.len(), failed.join("\n"));
    });
}

/// A stand-in for a builder of Heroku or Paketo: the same files at the same places, but small.
const DETECTOR: &str =
    "#!/bin/sh\n[ -e /workspace/index.html ] || { echo 'nothing fits'; exit 20; }\n";
const LIFECYCLE: &str = r#"#!/bin/sh
set -eu
pack=/layers/fake_pack
echo "the word is $(cat /platform/env/WORD)"
[ "$(id -u)" = 1000 ] || exit 1
if [ -e $pack/tool/bin/tool ]; then
    grep -q launch $pack/tool.toml && { echo 'types were kept'; exit 1; }
    grep -q 'version = "1"' $pack/tool.toml || { echo 'metadata was lost'; exit 1; }
    echo "found the tool of the last build"
fi
[ ! -e $pack/downloads ] || echo "found the downloads of the last build"
[ ! -e $pack/once ] || { echo 'once came back'; exit 1; }
mkdir -p $pack/tool/bin $pack/downloads $pack/once /layers/config
printf '#!/bin/sh\nexec httpd -f -p "$PORT" -h /workspace\n' > $pack/tool/bin/tool
chmod +x $pack/tool/bin/tool
# Go's modules look like this.
touch $pack/downloads/file; chmod 555 $pack/downloads
printf '[types]\nlaunch = true\nbuild = true\ncache = true\n\n[metadata]\nversion = "1"\n' > $pack/tool.toml
printf '[metadata]\nlaunch = true\n\n[types]\nlaunch = false\ncache = true\n' > $pack/downloads.toml
printf 'types = { launch = true, cache = false }\n' > $pack/once.toml
printf '[metadata]\nwords = 1\n' > $pack/store.toml
printf 'buildpack-default-process-type = "site"\n\n[[processes]]\n  type = "help"\n[[processes]]\n  type = "site"\n' > /layers/config/metadata.toml
"#;
const LAUNCHER: &str = r#"#!/bin/sh
export PATH="/layers/fake_pack/tool/bin:$PATH" SAYS='a "word" for $5 \ more'
case "$0" in
    */process/site) exec tool ;;
    */lifecycle/launcher) shift; exec "$@" ;;
    *) exit 1 ;;
esac
"#;

#[test]
fn builds_with_buildpacks() {
    run(async {
        let mut bench = Bench::new(IDLE);
        bench.build_ok(&bench.request(&app("dockerfile"), Method::Auto)).await;
        let _registry = Registry::beside(&bench);
        let dir = with_dockerfile(
            "FROM busybox:1.37\nCOPY cnb /cnb/lifecycle/\n\
             RUN chmod +x /cnb/lifecycle/* && adduser -D -u 1000 cnb && \
             mkdir -p /layers /workspace && chown 1000:1000 /layers /workspace\n\
             ENV CNB_USER_ID=1000 CNB_GROUP_ID=1000\nUSER 1000:1000\n",
        );
        fs::create_dir(dir.path().join("cnb")).unwrap();
        for (name, text) in [("detector", DETECTOR), ("builder", LIFECYCLE), ("launcher", LAUNCHER)]
        {
            fs::write(dir.path().join("cnb").join(name), text).unwrap();
        }
        push(&bench, dir.path(), "localhost:5000/builder:1");
        let run_image = with_dockerfile("FROM busybox:1.37\nUSER 1001:1000\n");
        push(&bench, run_image.path(), "localhost:5000/run:1");
        bench.builder.heroku.build = "localhost:5000/builder:1".into();
        bench.builder.heroku.run = "localhost:5000/run:1".into();

        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("index.html"), "one").unwrap();
        let mut request = bench.request(source.path(), Method::Heroku);
        request.env.insert("WORD".into(), Secret::from("hunter2-hunter2"));
        let (built, log) = bench.build(&request).await;
        built.unwrap_or_else(|error| panic!("{error}\n{}", text(&log)));
        // Once, although BuildKit is asked twice.
        assert_eq!(text(&log).matches("the word is ***").count(), 1, "{}", text(&log));
        assert!(!text(&log).contains("of the last build"), "{}", text(&log));
        assert!(Site::start(&request.image, 8080).wait().await.ends_with("one"));

        // A command of the user or a scheduled job runs without the launcher.
        let shell = |script: &str| {
            docker_text(&["run", "--rm", "--entrypoint=/bin/sh", &request.image, "-c", script])
        };
        assert_eq!(shell("command -v tool"), "/layers/fake_pack/tool/bin/tool");
        assert_eq!(shell("echo \"$SAYS\""), "a \"word\" for $5 \\ more");
        assert_eq!(shell("id -u"), "1001");
        assert_eq!(shell("ls /layers/fake_pack | grep -v toml"), "once\ntool");
        assert!(!image_holds(&request.image, "hunter2-hunter2"));

        // The next build starts with what the buildpacks wanted to keep, and sees new code and values.
        fs::write(source.path().join("index.html"), "two").unwrap();
        request.env.insert("WORD".into(), Secret::from("another-word"));
        let (built, log) = bench.build(&request).await;
        built.unwrap_or_else(|error| panic!("{error}\n{}", text(&log)));
        assert!(text(&log).contains("found the tool of the last build"), "{}", text(&log));
        assert!(text(&log).contains("found the downloads of the last build"), "{}", text(&log));
        assert!(Site::start(&request.image, 8080).wait().await.ends_with("two"));

        // Another app starts with nothing of it.
        let mut other = bench.request(source.path(), Method::Heroku);
        other.env.insert("WORD".into(), Secret::from("another-word"));
        let (built, log) = bench.build(&other).await;
        built.unwrap();
        assert!(!text(&log).contains("of the last build"), "{}", text(&log));

        let empty = tempfile::tempdir().unwrap();
        let (built, log) = bench.build(&bench.request(empty.path(), Method::Heroku)).await;
        assert!(message(built).contains("No Heroku buildpack fits"), "{}", text(&log));
        assert!(text(&log).contains("nothing fits"), "{}", text(&log));
    });
}

/// Whether the text is anywhere in the image, looked for in unpacked layers.
fn image_holds(image: &str, wanted: &str) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let find = "docker save \"$1\" | tar -x -C \"$2\" && cd \"$2\" && find . -type f | \
                while read -r file; do gzip -dc \"$file\" 2>/dev/null || cat \"$file\"; done | \
                grep -a -c -F \"$3\"";
    let folder = dir.path().to_str().unwrap();
    let out = Command::new("sh").args(["-c", find, "sh", image, folder, wanted]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim() != "0"
}

/// What buildpacks want in an app and the samples do not have, because Railpack works without.
fn prepare(name: &str, method: &Method, app: &Path, env: &mut BTreeMap<String, Secret>) {
    let write = |file: &str, text: &str| fs::write(app.join(file), text).unwrap();
    match (name, method) {
        // Its last version is from 2025 and has no newer Go.
        ("go", Method::Nixpacks) => write("go.mod", "module podnest-sample-go\n\ngo 1.23\n"),
        (_, Method::Nixpacks) => {}
        // It takes only names that look like an address.
        ("go", Method::Heroku) => write("go.mod", "module example.com/hello\n\ngo 1.26\n"),
        ("python", _) => {
            write("requirements.txt", "");
            write("Procfile", "web: python main.py\n");
        }
        ("php", _) => {
            let lock = r#"{"content-hash": "", "packages": [], "packages-dev": [], "aliases": [],
                "minimum-stability": "stable", "stability-flags": {}, "prefer-stable": false,
                "prefer-lowest": false, "platform": {"php": "^8.3"}, "platform-dev": {},
                "plugin-api-version": "2.6.0"}"#;
            write("composer.lock", lock);
            env.insert("BP_PHP_WEB_DIR".into(), Secret::from("."));
        }
        _ => {}
    }
}

/// Under the names that `deploy::facts` gives them. The app itself says nothing about a website.
#[test]
#[ignore = "downloads several GB from ghcr.io and cache.nixos.org"]
fn a_website_is_built_with_the_commands_and_the_folder_of_the_settings() {
    run(async {
        let app = tempfile::tempdir().unwrap();
        fs::write(app.path().join("package.json"), r#"{ "name": "a" }"#).unwrap();
        let build = |request: &mut BuildRequest, names: [&str; 3]| {
            let values = [
                "echo from >word",
                "mkdir out && cat word >out/index.html && ls -a >>out/index.html && echo lost >out/404.html",
                "out",
            ];
            for (name, value) in names.into_iter().zip(values) {
                request.env.insert(name.into(), value.into());
                request.facts.insert(name.into(), value.into());
            }
            request.env.insert("PODNEST_COMMIT".into(), "1234567".into());
            request.facts.insert("PODNEST_COMMIT".into(), "1234567".into());
        };
        let (railpack, _registry) = railpack_bench(&[app.path().to_owned()]).await;
        let (nixpacks, _other) = buildpacks_bench().await;
        for (bench, method, start) in
            [(&railpack, Method::Railpack, "RAILPACK"), (&nixpacks, Method::Nixpacks, "NIXPACKS")]
        {
            let folder = match start {
                "RAILPACK" => "RAILPACK_SPA_OUTPUT_DIR",
                _ => "PODNEST_OUTPUT_DIR",
            };
            let names =
                [format!("{start}_INSTALL_CMD"), format!("{start}_BUILD_CMD"), folder.into()];
            let mut request = bench.request(app.path(), method);
            build(&mut request, names.each_ref().map(String::as_str));
            let (built, log) = bench.build(&request).await;
            built.unwrap_or_else(|error| panic!("{start}: {error}\n{}", text(&log)));
            let site = Site::start(&request.image, 4321);
            let page = site.answer().await.unwrap();
            assert!(page.contains("from") && page.contains("package.json"), "{start}: {page}");
            let other = site.get("/about/us").await.unwrap();
            // Railpack has its own rules, which do not know this page.
            let (status, text) = match start {
                "RAILPACK" => ("HTTP/1.0 200", "package.json"),
                _ => ("HTTP/1.0 404", "lost"),
            };
            assert!(other.starts_with(status) && other.contains(text), "{start}: {other}");
        }
    });
}

/// None of them builds the sample `vite`, because it names no command that starts it. Paketo keeps
/// `node_modules` outside of the app, where Next.js does not find itself.
/// `PODNEST_TEST_SAMPLES="go node"` builds only some. Behind a network with its own certificates,
/// Heroku's Go, PHP and Python do not work, because their downloads trust only the public ones.
async fn builds_samples(method: fn() -> Method, names: &[&str]) {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let some = std::env::var("PODNEST_TEST_SAMPLES").ok();
    let wanted = |name: &&&str| some.as_ref().is_none_or(|all| all.split(' ').any(|n| n == **name));
    let names: Vec<_> = names.iter().filter(wanted).collect();
    assert!(!names.is_empty(), "no such sample app");
    let (bench, _registry) = buildpacks_bench().await;
    let mut failed = vec![];
    for name in names {
        let copy = tempfile::tempdir().unwrap();
        let from = format!("{}/.", samples.join(name).display());
        let done = Command::new("cp").args(["-r", &from]).arg(copy.path()).status().unwrap();
        assert!(done.success());
        let mut request = bench.request(copy.path(), method());
        prepare(name, &request.method, copy.path(), &mut request.env);
        request.memory_mb = 4096;
        request.env.insert("KEY".into(), Secret::from("hunter2-hunter2"));
        if std::env::var_os("SSL_CERT_FILE").is_some_and(|path| !path.is_empty()) {
            for name in ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "PIP_CERT", "CURL_CA_BUNDLE"] {
                let path = Secret::from("/etc/ssl/certs/ca-certificates.crt");
                request.env.insert(name.into(), path);
            }
        }
        let (built, log) = bench.build(&request).await;
        let answer = match built {
            Ok(_) => Site::start(&request.image, 4321).answer().await,
            Err(error) => Err(error.public_message()),
        };
        match answer {
            Ok(page) if page.contains("Hello from Podnest") => {
                assert!(!image_holds(&request.image, "hunter2-hunter2"), "{name}");
            }
            Ok(page) => failed.push(format!("== {name}\n{page}")),
            Err(error) => failed.push(format!("== {name}\n{error}\n{}", text(&log))),
        }
    }
    assert!(failed.is_empty(), "{} failed\n{}", failed.len(), failed.join("\n"));
}

#[test]
#[ignore = "downloads several GB from ghcr.io and cache.nixos.org"]
fn builds_the_sample_apps_with_nixpacks() {
    run(builds_samples(|| Method::Nixpacks, &["go", "nextjs", "node", "php", "python"]));
}

#[test]
#[ignore = "downloads 1 GB from Docker Hub"]
fn builds_the_sample_apps_with_heroku_buildpacks() {
    run(builds_samples(|| Method::Heroku, &["go", "nextjs", "node", "php", "python"]));
}

#[test]
#[ignore = "downloads 2 GB from Docker Hub"]
fn builds_the_sample_apps_with_paketo_buildpacks() {
    run(builds_samples(|| Method::Paketo, &["go", "node", "php", "python"]));
}

/// Without a certificate of the network, the images are used as they are.
async fn buildpacks_bench() -> (Bench, Option<Registry>) {
    let base = "ghcr.io/railwayapp/nixpacks:ubuntu-1745885067";
    let Some((mut bench, registry)) = bench_with_certificates().await else {
        return (Bench::new(Duration::from_secs(60 * 60)), None);
    };
    push_with_certificates(&bench, base, "localhost:5000/railwayapp/nixpacks:ubuntu-1745885067");
    for (from, to) in [
        (bench.builder.heroku.build.clone(), "localhost:5000/heroku:build"),
        (bench.builder.paketo.build.clone(), "localhost:5000/paketo:build"),
    ] {
        push_with_certificates(&bench, &from, to);
    }
    bench.builder.heroku.build = "localhost:5000/heroku:build".into();
    bench.builder.paketo.build = "localhost:5000/paketo:build".into();
    (bench, Some(registry))
}

#[test]
fn a_failed_build_says_why() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile("FROM busybox:1.37\nRUN echo almost; exit 3\n");
        let (built, log) = bench.build(&bench.request(source.path(), Method::Auto)).await;
        assert!(text(&log).contains("almost"), "{}", text(&log));
        let message = message(built);
        assert!(message.contains("exit code: 3"), "{message}");
    });
}

#[test]
fn a_stopped_build_stops() {
    run(async {
        let bench = Bench::shared();
        let source = with_dockerfile("FROM busybox:1.37\nRUN echo started; sleep 31337\n");
        let request = bench.request(source.path(), Method::Auto);
        let (log, mut lines) = mpsc::channel::<LogLine>(16);
        let stop = CancellationToken::new();
        let press = async {
            while lines.recv().await.expect("the build never started").text != "started" {}
            stop.cancel();
            let pressed = Instant::now();
            while lines.recv().await.is_some() {}
            pressed
        };
        let host = TestHost { free_bytes: 50 * GB };
        let (built, pressed) =
            tokio::join!(bench.builder.build(&host, &request, log, stop.clone()), press);
        assert!(message(built).contains("stopped"));
        while docker_text(&["top", &bench.name]).contains("31337") {
            assert!(pressed.elapsed() < Duration::from_secs(5), "still running");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(pressed.elapsed() < Duration::from_secs(5));
    });
}

#[test]
fn too_little_memory_says_so() {
    run(async {
        let bench = Bench::new(IDLE);
        let site = Site::start(&bench_site(), 8000);
        site.wait().await;
        let source = with_dockerfile("FROM busybox:1.37\nRUN tail /dev/zero\n");
        let mut request = bench.request(source.path(), Method::Auto);
        request.memory_mb = 64;
        let mut answers = 0;
        let build = bench.build(&request);
        tokio::pin!(build);
        let (built, log) = loop {
            tokio::select! {
                done = &mut build => break done,
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    site.get("/").await.expect("the site beside the build stopped answering");
                    answers += 1;
                }
            }
        };
        let message = message(built);
        assert!(
            message.contains("memory") && message.contains("64 MB"),
            "{message}\n{}",
            text(&log)
        );
        assert!(answers > 0);
        site.get("/").await.unwrap();
    });
}

/// A site that does not depend on any builder.
fn bench_site() -> String {
    let name = "podnest-test/site:1";
    docker_ok(&["build", "-q", "-t", name, app("dockerfile").to_str().unwrap()]);
    name.into()
}

#[test]
fn buildkit_sleeps_when_idle() {
    assert_eq!(IDLE, Duration::from_secs(60));
    run(async {
        let idle = Duration::from_secs(3);
        let bench = Bench::new(idle);
        let request = bench.request(&app("dockerfile"), Method::Auto);
        bench.build_ok(&request).await;
        let done = Instant::now();
        assert!(bench.running());
        // The uninstaller finds Podnest's helpers by `part`. `managed` is for the user's apps.
        for (kind, labels) in [("container", ".Config.Labels"), ("volume", ".Labels")] {
            let format = format!("{{{{json {labels}}}}}");
            let labels = docker_text(&[kind, "inspect", "-f", &format, &bench.name]);
            assert!(labels.contains(r#""dev.podnest.part":"buildkit""#), "{kind}: {labels}");
            assert!(!labels.contains("dev.podnest.managed"), "{kind}: {labels}");
        }
        // A build in between starts the wait again.
        tokio::time::sleep(Duration::from_secs(2)).await;
        bench.build_ok(&request).await;
        let again = Instant::now();
        assert!(again - done > Duration::from_secs(2));
        while bench.running() {
            assert!(again.elapsed() < Duration::from_secs(10), "it never slept");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(again.elapsed() >= idle, "it slept too early");
        // And it wakes up for the next one.
        bench.build_ok(&request).await;
    });
}

#[test]
fn a_build_left_over_from_a_crash_is_stopped() {
    run(async {
        let bench = Bench::new(IDLE);
        bench.build_ok(&bench.request(&app("dockerfile"), Method::Auto)).await;
        docker_ok(&["exec", "-d", &bench.name, "sleep", "4242"]);
        // What `engine` does when it starts again.
        let next = Builder::new(&bench.name, IDLE).unwrap();
        next.stop_leftovers().await.unwrap();
        assert!(!bench.running());
        // Without a container there is nothing to do.
        Builder::new("podnest-test-none", IDLE).unwrap().stop_leftovers().await.unwrap();
    });
}

/// An older Podnest made it on Docker's own network, where the firewall does not hold.
#[test]
fn the_builder_moves_to_its_own_network() {
    run(async {
        let bench = Bench::new(IDLE);
        let network = || {
            let format = "{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}";
            docker_text(&["inspect", "-f", format, &bench.name])
        };
        let request = bench.request(&app("dockerfile"), Method::Auto);
        bench.build_ok(&request).await;
        assert_eq!(network(), "podnest-builds");
        let image = docker_text(&["inspect", "-f", "{{.Config.Image}}", &bench.name]);
        docker_ok(&["rm", "-f", &bench.name]);
        docker_ok(&["create", "--name", &bench.name, &image]);
        let next = Builder::new(&bench.name, IDLE).unwrap();
        let (log, _lines) = mpsc::channel(1000);
        let host = TestHost { free_bytes: 50 * GB };
        next.build(&host, &request, log, CancellationToken::new()).await.unwrap();
        assert_eq!(network(), "podnest-builds");
    });
}

#[test]
fn a_build_that_tries_a_private_address_is_explained() {
    run(async {
        let bench = Bench::shared();
        for line in [
            "echo 'connect ETIMEDOUT 10.0.0.5:4873' >&2; exit 1",
            "echo 'wget: download timed out' >&2; false http://10.0.0.5/",
        ] {
            let source = with_dockerfile(&format!("FROM busybox:1.37\nRUN {line}\n"));
            let (built, _) = bench.build(&bench.request(source.path(), Method::Auto)).await;
            let message = message(built);
            assert!(message.contains("10.0.0.5") && message.contains("private"), "{message}");
        }
    });
}

/// As if `engine` stopped between making the container and writing its settings.
#[test]
fn a_builder_without_its_settings_gets_them() {
    run(async {
        let bench = Bench::new(IDLE);
        bench.build_ok(&bench.request(&app("dockerfile"), Method::Auto)).await;
        let get = |what: &str| docker_text(&["inspect", "-f", what, &bench.name]);
        let image = get("{{.Config.Image}}");
        let settings = get(r#"{{index .Config.Labels "dev.podnest.settings"}}"#);
        docker_ok(&["rm", "-f", &bench.name]);
        // The text that Docker prints has lost the last line break of the label.
        let label = format!("dev.podnest.settings={settings}\n");
        let network = "--network=podnest-builds";
        docker_ok(&[
            "create",
            "--name",
            &bench.name,
            "--privileged",
            network,
            "--label",
            &label,
            &image,
        ]);
        let made = get("{{.Id}}");

        let next = Builder::new(&bench.name, IDLE).unwrap();
        let source = with_dockerfile("# syntax=busybox:1.37\nFROM busybox:1.37\n");
        let (log, _lines) = mpsc::channel(1000);
        let host = TestHost { free_bytes: 50 * GB };
        let request = bench.request(source.path(), Method::Auto);
        let built = next.build(&host, &request, log, CancellationToken::new()).await;
        let message = message(built);
        assert!(message.contains("# syntax"), "{message}");
        assert_eq!(get("{{.Id}}"), made, "this test needs the container it made");
    });
}

/// A reader decides by itself which cache folders a step gets.
#[test]
fn only_the_official_reader_reads_a_dockerfile() {
    run(async {
        let bench = Bench::shared();
        let with = async |syntax: &str| {
            let source = with_dockerfile(&format!("# syntax={syntax}\nFROM busybox:1.37\n"));
            bench.build(&bench.request(source.path(), Method::Auto)).await.0
        };
        with("docker/dockerfile:1").await.unwrap();
        for other in ["busybox:1.37", "docker/dockerfile-upstream", "ghcr.io/docker/dockerfile"] {
            let message = message(with(other).await);
            assert!(message.contains("# syntax"), "{other}: {message}");
        }
    });
}

#[test]
fn an_app_cannot_name_the_cache_folder_of_another() {
    run(async {
        let bench = Bench::shared();
        let mount = |id: &str, run: &str| {
            let line = format!("RUN --mount=type=cache,id={id},target=/cache {run}");
            with_dockerfile(&format!("FROM busybox:1.37\n{line}\n"))
        };
        let first = mount("npm", "echo secret > /cache/file");
        let first = bench.request(first.path(), Method::Auto);
        bench.build_ok(&first).await;
        let app = first.image.split(':').next().unwrap();
        // Were its name easy to guess, any reader that Podnest lets in by mistake could use it.
        let folders = docker_text(&["exec", &bench.name, "buildctl", "du", "--verbose"]);
        assert!(folders.contains("exec.cachemount") && !folders.contains(app), "{folders}");
        for id in ["npm".to_owned(), format!("{app}/npm"), format!("../{app}/npm")] {
            let other = mount(&id, "test ! -e /cache/file");
            bench.build_ok(&bench.request(other.path(), Method::Auto)).await;
        }
    });
}

#[test]
fn a_full_disk_stops_builds() {
    run(async {
        let bench = Bench::new(IDLE);
        let request = bench.request(&app("dockerfile"), Method::Auto);
        let (log, _lines) = mpsc::channel(16);
        let host = TestHost { free_bytes: GB };
        let built = bench.builder.build(&host, &request, log, CancellationToken::new()).await;
        assert!(message(built).contains("disk"));
    });
}

#[test]
fn what_cannot_be_built_is_refused_before_it_starts() {
    run(async {
        let bench = Bench::new(IDLE);
        let source = with_dockerfile("FROM scratch\n");
        std::os::unix::fs::symlink("/etc", source.path().join("out")).unwrap();
        let ask = |change: fn(&mut BuildRequest)| {
            let mut request = bench.request(source.path(), Method::Auto);
            change(&mut request);
            let bench = &bench;
            async move { message(bench.build(&request).await.0) }
        };
        let outside = "outside the repository";
        assert!(ask(|r| r.root_dir = "../..".into()).await.contains(outside));
        assert!(ask(|r| r.root_dir = "out".into()).await.contains(outside));
        assert!(
            ask(|r| r.method = Method::Static { dir: "out".into(), single_page: false })
                .await
                .contains(outside)
        );
        assert!(ask(|r| r.root_dir = "shop".into()).await.contains("\"shop\""));
        let missing = |r: &mut BuildRequest| {
            r.method = Method::Dockerfile { path: "deploy/Dockerfile".into(), stage: None }
        };
        assert!(ask(missing).await.contains("\"deploy/Dockerfile\""));
        let bad_name = |r: &mut BuildRequest| {
            r.env.insert("A,src=/etc/passwd".into(), Secret::from("x"));
        };
        assert!(ask(bad_name).await.contains("letters"));
        assert!(ask(|r| r.memory_mb = 0).await.contains("memory"));
        assert!(ask(|r| r.image = "x,push=true".into()).await.contains("image"));
    });
}

/// A Git server on this machine that asks for a password, like GitHub does for a private repo.
struct GitServer {
    _dir: tempfile::TempDir,
    address: String,
    first: String,
    latest: String,
    /// The folder that the server's `repo.git` is made from.
    work: PathBuf,
    connections: Arc<AtomicUsize>,
    signed_in: Arc<Mutex<Vec<String>>>,
    /// How many of the next answers with code end in the middle.
    broken: Arc<AtomicUsize>,
}

const TOKEN: &str = "ghs_hunter2";

impl GitServer {
    async fn start() -> Self {
        Self::with(&["init", "-q"]).await
    }

    async fn with(init: &[&str]) -> Self {
        allow_this_machine();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        fs::create_dir(&work).unwrap();
        let git = |args: &[&str]| git_in(&work, args);
        git(init);
        let mut commits = vec![];
        for version in ["one", "two"] {
            fs::write(work.join("version"), version).unwrap();
            git(&["add", "."]);
            git(&["commit", "-q", "-m", version]);
            commits.push(git(&["rev-parse", "HEAD"]));
        }
        for name in ["repo", "public", "lib", "lib-secret", "secret"] {
            let name = &format!("../{name}.git");
            git(&["clone", "-q", "--bare", ".", name]);
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let signed_in = Arc::new(Mutex::new(Vec::new()));
        let broken = Arc::new(AtomicUsize::new(0));
        let (count, seen, breaks) = (connections.clone(), signed_in.clone(), broken.clone());
        let root = dir.path().to_owned();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(answer_git(stream, root.clone(), seen.clone(), breaks.clone()));
            }
        });
        let latest = commits.pop().unwrap();
        let first = commits.pop().unwrap();
        Self { _dir: dir, address, first, latest, work, connections, signed_in, broken }
    }

    /// A new commit that has the first one as a submodule at this address.
    fn with_submodule(&self, url: &str) -> String {
        let text = format!("[submodule \"sub\"]\n\tpath = sub\n\turl = {url}\n");
        fs::write(self.work.join(".gitmodules"), text).unwrap();
        let link = format!("160000,{},sub", self.first);
        git_in(&self.work, &["add", "."]);
        git_in(&self.work, &["update-index", "--add", "--cacheinfo", &link]);
        git_in(&self.work, &["commit", "-q", "-m", "submodule"]);
        git_in(&self.work, &["push", "-q", "-f", "../repo.git", "HEAD:refs/heads/submodule"]);
        git_in(&self.work, &["rev-parse", "HEAD"])
    }

    /// A new commit in the repository `to`, with these submodules: path, address and commit.
    fn with_submodules(&self, to: &str, modules: &[(&str, &str, &str)]) -> String {
        git_in(&self.work, &["read-tree", &self.first]);
        let mut text = String::new();
        for (path, url, commit) in modules {
            text += &format!("[submodule \"{path}\"]\n\tpath = {path}\n\turl = {url}\n");
            let link = format!("160000,{commit},{path}");
            git_in(&self.work, &["update-index", "--add", "--cacheinfo", &link]);
        }
        fs::write(self.work.join(".gitmodules"), text).unwrap();
        git_in(&self.work, &["add", ".gitmodules"]);
        git_in(&self.work, &["commit", "-q", "--allow-empty", "-m", "submodules"]);
        let to = format!("../{to}.git");
        git_in(&self.work, &["push", "-q", "-f", &to, "HEAD:refs/heads/submodules"]);
        git_in(&self.work, &["rev-parse", "HEAD"])
    }

    fn url(&self, token: &str) -> Secret {
        self.url_of("repo", token)
    }

    fn url_of(&self, name: &str, token: &str) -> Secret {
        format!("http://x-access-token:{token}@{}/{name}.git", self.address).into()
    }

    /// The repositories that were asked for with a sign-in since the last call.
    fn signed_in(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.signed_in.lock().unwrap()).into_iter().collect()
    }
}

fn git_in(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        // Some machines have Git LFS here, which adds hooks of its own.
        .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// One request, handed to the program that Git itself ships for this.
async fn answer_git(
    stream: TcpStream,
    root: PathBuf,
    signed_in: Arc<Mutex<Vec<String>>>,
    broken: Arc<AtomicUsize>,
) -> std::io::Result<()> {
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

    if !header("authorization").is_empty() {
        let name = target.split('/').nth(1).unwrap_or_default();
        signed_in.lock().unwrap().push(name.to_owned());
    }
    if let Some(rest) = target.strip_prefix("/moved.git/") {
        let answer = format!(
            "HTTP/1.1 302 Moved\r\nLocation: /secret.git/{rest}\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        );
        return stream.write_all(answer.as_bytes()).await;
    }
    let expected = BASE64_STANDARD.encode(format!("x-access-token:{TOKEN}"));
    let allowed = if target.starts_with("/public.git/") {
        header("authorization").is_empty()
    } else {
        header("authorization") == format!("Basic {expected}")
    };
    if !allowed {
        return stream
            .write_all(
                b"HTTP/1.1 401 No\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let breaks = method == "POST"
        && broken
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1))
            .is_ok();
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
    stream.write_all(if breaks { &out[..out.len() - 30] } else { &out }).await
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> (Error, String) {
    let error = result.unwrap_err();
    let all = format!("{error} {error:?} {}", error.public_message());
    (error, all)
}

#[test]
fn fetches_a_commit_without_keeping_the_token() {
    run(async {
        let server = GitServer::start().await;
        for (commit, version) in [(&server.latest, "two"), (&server.first, "one")] {
            let dir = tempfile::tempdir().unwrap();
            fetch(&server.url(TOKEN), commit, dir.path(), Reach::new(true), &[]).await.unwrap();
            assert_eq!(fs::read_to_string(dir.path().join("version")).unwrap(), version);
            // Only the app's files are left, so there is no place for the token.
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    });
}

/// Git keeps the two kinds of repository apart: one cannot fetch from the other.
#[test]
fn a_repository_with_sha256_works_like_any_other() {
    run(async {
        let server = GitServer::with(&["init", "-q", "--object-format=sha256"]).await;
        let (url, reach) = (server.url(TOKEN), Reach::new(true));
        let (first, latest) = (&server.first, &server.latest);
        assert_eq!(latest.len(), 64);
        let dir = tempfile::tempdir().unwrap();
        let commit = fetch(&url, latest, dir.path(), reach, &[]).await.unwrap();
        assert_eq!((commit.id, commit.message), (latest.clone(), "two".into()));
        assert_eq!(fs::read_to_string(dir.path().join("version")).unwrap(), "two");

        let all = history(&url, latest, reach).await.unwrap();
        assert_eq!(all, [first.clone(), latest.clone()].into());
        assert!(is_on(&url, None, first, reach).await.unwrap());
        for (place, differs) in [("version", true), ("docs/**", false)] {
            let places = [place.to_owned()];
            assert_eq!(differ(&url, first, latest, &places, reach).await.unwrap(), differs);
        }
        assert!(!says_skip(&url, latest, reach).await.unwrap());
        git_in(&server.work, &["commit", "-q", "--allow-empty", "-m", "three [skip ci]"]);
        git_in(&server.work, &["push", "-q", "../repo.git", "HEAD:refs/heads/skipped"]);
        let skipped = git_in(&server.work, &["rev-parse", "HEAD"]);
        assert!(says_skip(&url, &skipped, reach).await.unwrap());

        let dir = tempfile::tempdir().unwrap();
        let missing = "0123456789abcdef".repeat(4);
        let (error, all) = refused(fetch(&url, &missing, dir.path(), reach, &[]).await);
        assert!(error.public_message().contains("0123456 is not in"), "{all}");
    });
}

#[test]
fn a_broken_connection_is_tried_again() {
    run(async {
        let server = GitServer::start().await;
        let get = async |token: &str, commit: &str| {
            let dir = tempfile::tempdir().unwrap();
            let before = server.connections.load(Ordering::Relaxed);
            let got = fetch(&server.url(token), commit, dir.path(), Reach::new(true), &[]).await;
            let page = fs::read_to_string(dir.path().join("version")).unwrap_or_default();
            (got.map(|got| (got.notes, page)), server.connections.load(Ordering::Relaxed) - before)
        };
        let (got, usual) = get(TOKEN, &server.latest).await;
        assert_eq!(got.unwrap(), (vec![], "two".into()));
        server.broken.store(1, Ordering::Relaxed);
        let (notes, page) = get(TOKEN, &server.latest).await.0.unwrap();
        assert_eq!(page, "two");
        assert!(notes[0].contains("Try 2 worked"), "{notes:?}");

        // It does not go on for ever.
        server.broken.store(100, Ordering::Relaxed);
        assert!(get(TOKEN, &server.latest).await.0.is_err());
        assert!(server.broken.load(Ordering::Relaxed) >= 94);
        server.broken.store(0, Ordering::Relaxed);

        // What a second try cannot change is asked for once.
        for (token, commit) in [("wrong", &*server.latest), (TOKEN, &"0123456789".repeat(4))] {
            let (got, asked) = get(token, commit).await;
            assert!(got.is_err() && asked <= usual, "{asked} instead of {usual}");
        }
    });
}

#[test]
fn a_missing_commit_says_so() {
    run(async {
        let server = GitServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let missing = "0123456789012345678901234567890123456789";
        let (error, all) =
            refused(fetch(&server.url(TOKEN), missing, dir.path(), Reach::new(true), &[]).await);
        assert!(error.public_message().contains("0123456"), "{all}");
        assert!(!all.contains(TOKEN) && !all.contains(&server.address), "{all}");
    });
}

#[test]
fn a_refused_token_says_so() {
    run(async {
        let server = GitServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let result =
            fetch(&server.url("ghs_wrong"), &server.latest, dir.path(), Reach::new(true), &[])
                .await;
        let (error, all) = refused(result);
        assert!(error.public_message().contains("access"), "{all}");
        assert!(!all.contains("ghs_wrong"), "{all}");
    });
}

#[test]
fn only_real_git_addresses_and_commits_are_fetched() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let commit = "0123456789012345678901234567890123456789";
        let addresses = [
            "/etc",
            "file:///etc",
            "git://example.com/a.git",
            "ext::sh -c id",
            "--upload-pack=id",
            "",
            "-x@host:repo",
        ];
        for address in addresses {
            let error = fetch(&Secret::from(address), commit, dir.path(), Reach::new(true), &[])
                .await
                .unwrap_err();
            assert_eq!(error.code(), "invalid", "{address}");
        }
        for commit in ["--upload-pack=id", "main", ""] {
            let url = Secret::from("https://example.com/a.git");
            assert_eq!(
                fetch(&url, commit, dir.path(), Reach::new(true), &[]).await.unwrap_err().code(),
                "invalid"
            );
        }
    });
}

/// Answers every request with the same text.
async fn answer_all(answer: String) -> String {
    allow_this_machine();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).await;
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    address
}

#[test]
fn a_typed_address_never_leads_into_the_servers_own_network() {
    run(async {
        let server = GitServer::start().await;
        let port = server.address.rsplit(':').next().unwrap();
        let refused_for = async |url: &str, first_team: bool, because: &str| {
            let url = Secret::from(url);
            let (reach, dir) = (Reach::new(first_team), tempfile::tempdir().unwrap());
            let commit = &server.latest;
            for (error, all) in [
                refused(newest(&url, None, reach).await),
                refused(is_on(&url, None, commit, reach).await),
                refused(fetch(&url, commit, dir.path(), reach, &[]).await),
            ] {
                assert_eq!(error.code(), "invalid");
                assert!(error.public_message().contains(because), "{}: {all}", url.expose());
            }
        };
        for url in [
            format!("http://0.0.0.0:{port}/repo.git"),
            format!("http://[::]:{port}/repo.git"),
            "https://169.254.169.254/latest".into(),
            "ssh://git@169.254.169.254/a.git".into(),
            "git@0.0.0.0:a/b.git".into(),
        ] {
            refused_for(&url, true, "leads to this server itself").await;
        }
        for url in ["http://10.0.0.5/a.git", "https://192.168.1.1/a.git", "git@10.0.0.5:a/b.git"] {
            refused_for(url, false, "private network").await;
        }
        assert_eq!(server.connections.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn a_redirect_is_followed_only_where_the_address_itself_may_lead() {
    run(async {
        let server = GitServer::start().await;
        let port = server.address.rsplit(':').next().unwrap();
        let redirect = async |host: &str| {
            let to = format!("http://{host}:{port}/repo.git/info/refs?service=git-upload-pack");
            let answer = format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            );
            let url = Secret::from(format!("http://{}/repo.git", answer_all(answer).await));
            refused(newest(&url, None, Reach::new(true)).await).1
        };
        let all = redirect("0.0.0.0").await;
        assert!(all.contains("leads to this server itself"), "{all}");
        assert_eq!(server.connections.load(Ordering::Relaxed), 0);
        // The server asks for its password, so Git did get there.
        redirect("127.0.0.1").await;
        assert_ne!(server.connections.load(Ordering::Relaxed), 0);
    });
}

/// Whoever writes the commit chooses the address, so Podnest's own access is not for it.
#[test]
fn only_a_public_submodule_is_fetched() {
    run(async {
        let server = GitServer::start().await;
        let (address, port) = (&server.address, server.address.rsplit(':').next().unwrap());
        let get = async |url: String| {
            let (commit, dir) = (server.with_submodule(&url), tempfile::tempdir().unwrap());
            let got = fetch(&server.url(TOKEN), &commit, dir.path(), Reach::new(true), &[]).await;
            (got, dir)
        };
        // This server answers only without a token here.
        let (got, dir) = get(format!("http://{address}/public.git")).await;
        got.unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("sub/version")).unwrap(), "one");

        for (url, because) in [
            (format!("http://{address}/repo.git"), "Git says"),
            (format!("ssh://git@{address}/public.git"), "Git says"),
            // It also leads to this machine, but the tests' switch allows only 127.0.0.1.
            (format!("http://0.0.0.0:{port}/public.git"), "on this server"),
            // Even for the first team, because a stranger's pull request could ask for it.
            ("http://10.0.0.5/public.git".into(), "in a private network"),
        ] {
            let (_, all) = refused(get(url.clone()).await.0);
            assert!(all.contains("must be public") && all.contains(because), "{url}: {all}");
            assert!(!all.contains(TOKEN), "{url}: {all}");
        }
    });
}

/// A person names the repositories. The code only says which of them it wants.
#[test]
fn a_named_private_submodule_is_fetched_however_its_address_is_written() {
    run(async {
        let server = GitServer::start().await;
        let (address, first) = (&server.address, &*server.first);
        let named = [server.url_of("lib", TOKEN)];
        for url in [
            format!("http://{address}/lib.git"),
            format!("http://{address}/lib/"),
            format!("http://someone@{address}/LIB.git"),
            "../lib.git".into(),
            "git@127.0.0.1:lib.git".into(),
            "ssh://git@127.0.0.1:2222/lib.git".into(),
        ] {
            let modules = [("libs/a", &*url, first), ("public", "../public.git", first)];
            let commit = server.with_submodules("repo", &modules);
            let dir = tempfile::tempdir().unwrap();
            let got =
                fetch(&server.url(TOKEN), &commit, dir.path(), Reach::new(true), &named).await;
            got.unwrap_or_else(|error| panic!("{url}: {error}"));
            for path in ["libs/a", "public"] {
                let version = fs::read_to_string(dir.path().join(path).join("version")).unwrap();
                assert_eq!(version, "one", "{url}: {path}");
            }
            // It would hold the address and the history.
            assert!(!dir.path().join("libs/a/.git").exists(), "{url}");
            assert_eq!(server.signed_in(), set(&["repo.git", "lib.git"]), "{url}");
        }
    });
}

#[test]
fn a_kept_git_folder_has_one_commit_and_no_address() {
    run(async {
        let server = GitServer::start().await;
        let named = [server.url_of("lib", TOKEN)];
        let modules =
            [("libs/a", "../lib.git", &*server.first), ("b", "../public.git", &*server.first)];
        let commit = server.with_submodules("repo", &modules);
        let dir = tempfile::tempdir().unwrap();
        let (url, reach) = (server.url(TOKEN), Reach::new(true));
        fetch_with(&url, &commit, dir.path(), reach, &named, true).await.unwrap();

        assert_eq!(git_in(dir.path(), &["rev-parse", "HEAD"]), commit);
        assert_eq!(git_in(dir.path(), &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(git_in(dir.path(), &["status", "--porcelain"]), "");
        let mut left: Vec<_> = fs::read_dir(dir.path().join(".git"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["HEAD", "config", "index", "objects", "refs", "shallow"]);
        let config = fs::read_to_string(dir.path().join(".git/config")).unwrap();
        assert!(!config.contains("http") && !config.contains(TOKEN), "{config}");
        for path in ["libs/a", "b"] {
            assert!(dir.path().join(path).join("version").exists(), "{path}");
            assert!(!dir.path().join(path).join(".git").exists(), "{path}");
        }
    });
}

#[test]
fn a_private_submodule_that_nobody_named_never_gets_the_sign_in() {
    run(async {
        let server = GitServer::start().await;
        let (address, first) = (&server.address, &*server.first);
        let get = async |modules: &[(&str, &str, &str)], names: &[&str]| {
            let commit = server.with_submodules("repo", modules);
            let named: Vec<_> = names.iter().map(|name| server.url_of(name, TOKEN)).collect();
            let dir = tempfile::tempdir().unwrap();
            let got =
                fetch(&server.url(TOKEN), &commit, dir.path(), Reach::new(true), &named).await;
            (got, dir)
        };
        for url in [
            format!("http://{address}/secret.git"),
            format!("http://{address}/lib-secret.git"),
            format!("http://{address}/lib.git/../secret.git"),
            format!("http://{address}/lib.git/%2e%2e/secret.git"),
            format!("http://{address}/secret.git?/lib.git"),
            format!("http://{address}/secret.git#/lib.git"),
            "git@127.0.0.1:secret.git".into(),
        ] {
            let modules = [("lib", "../lib.git", first), ("x", &*url, first)];
            let (_, all) = refused(get(&modules, &["lib"]).await.0);
            assert!(all.contains("\"x\"") && all.contains("must be public"), "{url}: {all}");
            assert!(!all.contains(TOKEN), "{url}: {all}");
            assert!(server.signed_in().is_subset(&set(&["repo.git", "lib.git"])), "{url}");
        }

        // Two names for one place, so that Podnest and Git could mean different ones.
        let double = "[submodule \"a\"]\n\tpath = x\n\turl = ../secret.git\n\
             [submodule \"b\"]\n\tpath = x\n\turl = ../lib.git\n";
        server.with_submodules("repo", &[("x", "../lib.git", first)]);
        fs::write(server.work.join(".gitmodules"), double).unwrap();
        git_in(&server.work, &["add", ".gitmodules"]);
        git_in(&server.work, &["commit", "-qm", "two names"]);
        git_in(&server.work, &["push", "-qf", "../repo.git", "HEAD:refs/heads/submodules"]);
        let commit = git_in(&server.work, &["rev-parse", "HEAD"]);
        let (dir, named) = (tempfile::tempdir().unwrap(), [server.url_of("lib", TOKEN)]);
        let _ = fetch(&server.url(TOKEN), &commit, dir.path(), Reach::new(true), &named).await;
        assert!(server.signed_in().is_subset(&set(&["repo.git", "lib.git"])));

        // A submodule inside the named one is asked about by its own name.
        let inner = server.with_submodules("lib", &[("in", "../secret.git", first)]);
        let modules = [("lib", "../lib.git", &*inner)];
        let (_, all) = refused(get(&modules, &["lib"]).await.0);
        assert!(all.contains("\"in\"") && all.contains("must be public"), "{all}");
        assert!(!server.signed_in().contains("secret.git"));
        let (got, dir) = get(&modules, &["lib", "secret"]).await;
        got.unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("lib/in/version")).unwrap(), "one");
        assert!(!dir.path().join("lib/.git").exists() && !dir.path().join("lib/in/.git").exists());

        // Code that asks for ever more ends.
        let mut deep = first.to_owned();
        for _ in 0..11 {
            deep = server.with_submodules("lib", &[("in", "../lib.git", &*deep)]);
        }
        let (_, all) = refused(get(&[("lib", "../lib.git", &*deep)], &["lib"]).await.0);
        assert!(all.contains("more than 10 inside each other"), "{all}");

        // Nor does the host lead the sign-in somewhere else.
        server.signed_in();
        let (_, all) = refused(get(&[("m", "../moved.git", first)], &["moved"]).await.0);
        assert!(all.contains("\"m\"") && !all.contains(TOKEN), "{all}");
        assert_eq!(server.signed_in(), set(&["repo.git", "moved.git"]));
    });
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn other_teams_do_not_see_what_the_server_said() {
    run(async {
        let answer = "HTTP/1.1 418 Inside\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let url = Secret::from(format!("http://{}/repo.git", answer_all(answer.into()).await));
        let (_, all) = refused(newest(&url, None, Reach::new(true)).await);
        assert!(all.contains("418"), "{all}");
        let (_, all) = refused(newest(&url, None, Reach::new(false)).await);
        assert!(!all.contains("418") && all.contains("Could not get"), "{all}");
    });
}

/// Whoever runs a Git server chooses how long its answer is.
#[test]
fn a_list_without_end_is_not_read_to_its_end() {
    run(async {
        let listed = async |count: usize| {
            // The list of a Git server that only gives out files.
            let id = "1".repeat(40);
            let lines = (0..count).map(|n| format!("{id}\trefs/tags/v1.{n}\n"));
            let body: String = lines.collect();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let url = Secret::from(format!("http://{}/repo.git", answer_all(answer).await));
            (tags(&url, Reach::new(true)).await, newest(&url, Some("main"), Reach::new(true)).await)
        };
        let (all, main) = listed(1000).await;
        // The highest version, and not the one that is listed last.
        assert_eq!(all.unwrap()[0].branch, "v1.999");
        assert!(main.unwrap_err().public_message().contains("no branch"));
        // A part of the list could end before the newest version, so there is no answer then.
        let error = listed(100_000).await.0.unwrap_err();
        assert!(error.public_message().contains("too many tags"), "{error}");
    });
}
