//! Scans of the images that apps run from. Needs Docker and mirror.gcr.io.

use std::{fs, path::PathBuf, process::Command, sync::Arc, time::Duration};

use podnest_actions::{
    Cx, LOCAL_SERVER, Outcome,
    areas::{
        projects::CreateProject,
        server_safety::{BLOCK_DEPLOYS, ScanImages, Severity, read_images},
        services::CreateService,
        settings::ChangeSettings,
    },
    run,
    testing::Team,
};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::{environments, jobs},
    kinds::{JobState, ServiceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::{AS_FAST_AS_THE_DISK, Apart, FILES, Files, Host, KEPT, LocalHost},
    routes::Caddy,
    server_safety::{SCANNER, Scanner, allow, allow_with, scan_with},
    work::Work,
};
use tokio::sync::Mutex;

/// The scanner's container has one name per server.
static ONE: Mutex<()> = Mutex::const_new(());

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// An image, removed at the end.
struct Image(String);

impl Image {
    fn build(name: &str, dockerfile: &str, files: &[(&str, &[u8])]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for (path, content) in [("Dockerfile", dockerfile.as_bytes())].iter().chain(files) {
            fs::write(folder.path().join(path), content).unwrap();
        }
        let image = Self(new_id(name));
        docker(&["build", "-q", "-t", &image.0, folder.path().to_str().unwrap()]);
        image
    }

    /// The scanner as it is, but it trusts who this machine trusts. Some test machines look into
    /// all traffic.
    fn scanner() -> Self {
        let trusted = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
        let trusted = trusted.unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".into());
        let dockerfile =
            format!("FROM {SCANNER}\nCOPY ca.crt /etc/ssl/certs/ca-certificates.crt\n");
        Self::build("podnest-test-scanner", &dockerfile, &[("ca.crt", &fs::read(trusted).unwrap())])
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        Command::new("docker").args(["rmi", "-f", &self.0]).output().ok();
    }
}

struct Container(String);

impl Container {
    fn start(image: &str, service_id: &str) -> Self {
        let container = Self(new_id("podnest-test-scanned"));
        let service = format!("dev.podnest.service={service_id}");
        docker(&[
            "run",
            "-d",
            "--name",
            &container.0,
            "--label",
            "dev.podnest.managed=true",
            "--label",
            &service,
            image,
            "sleep",
            "600",
        ]);
        container
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", &self.0]).output().ok();
    }
}

fn local() -> LocalHost {
    LocalHost::new("/var/run/docker.sock".into(), &Config::from_env().unwrap())
}

fn engine(cx: &Cx) -> Arc<Engine> {
    let config = Config::from_env().unwrap();
    let caddy = Caddy::new("/nowhere/admin.sock".into());
    // Nothing is built here, so its container is never started.
    let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
    Arc::new(Engine::new(cx.clone(), config, Arc::new(local()), caddy, builder))
}

async fn environment(cx: &Cx, team: &Team) -> String {
    let project = run(cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
    let Outcome::Done { value: output, .. } = project else { panic!("it waits for approval") };
    let environments = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(output.id))
        .one(cx.db.read());
    environments.await.unwrap().unwrap().id
}

async fn app(cx: &Cx, team: &Team, environment: &str, name: &str) -> String {
    let create = CreateService::new(environment, ServiceKind::App, name);
    let app = run(cx, &team.owner, create).await.unwrap();
    let Outcome::Done { value: output, .. } = app else { panic!("it waits for approval") };
    output.id
}

fn apart(command: &str, files_of: Option<&str>) -> Apart {
    Apart {
        name: new_id("podnest-test-apart"),
        image: "busybox:1.37".into(),
        start: vec![],
        command: ["sh", "-c", command].map(str::to_owned).to_vec(),
        volume: "podnest-test-apart".into(),
        files: files_of.map(|id| Files::OfContainer(id.to_owned())),
        memory_mb: 32,
        limit: Duration::from_secs(60),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_apart_only_reads_an_app_and_has_no_network() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let image = Image::build(
        "podnest-test-app",
        "FROM busybox:1.37\nRUN echo hidden >/secret && chown 1000:1000 /secret && chmod 600 /secret\n",
        &[],
    );
    let running = Container::start(&image.0, "none");
    let run = async |command: &str, files: bool| {
        let apart = apart(command, files.then_some(running.0.as_str()));
        let output = host.run_apart(&apart).await.unwrap();
        (output.exit_code, String::from_utf8_lossy(&output.out).trim().to_owned())
    };
    assert_eq!(run(&format!("echo list >{KEPT}/list"), false).await.0, 0);
    assert_eq!(
        run(&format!("cat {FILES}/secret {KEPT}/list"), true).await,
        (0, "hidden\nlist".into())
    );
    for write in [format!("echo x >{FILES}/x"), format!("echo x >{KEPT}/list"), "echo x >/x".into()]
    {
        assert_ne!(run(&write, true).await.0, 0, "{write}");
    }
    assert_eq!(run("ls /sys/class/net", true).await.1, "lo");
    // The network of builds, which reaches only the internet.
    let (_, address) = run("ip -4 addr show eth0", false).await;
    assert!(address.contains("inet 10.211.127."), "{address}");
    assert!(host.run_apart(&apart("true", Some("nobody"))).await.is_err());
    host.remove_volume("podnest-test-apart").await.unwrap();
}

/// Otherwise what waits for a slow disk fills its memory, and Linux ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_writes_much_waits_for_the_disk() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let run = async |command: &str| {
        let start = AS_FAST_AS_THE_DISK.map(str::to_owned).to_vec();
        let volume = "podnest-test-disk".to_owned();
        let apart = Apart { start, volume, memory_mb: 512, ..apart(command, None) };
        let output = host.run_apart(&apart).await.unwrap();
        (output.exit_code, String::from_utf8_lossy(&output.out).trim().to_owned())
    };
    // It ends only after it was seen standing still.
    let watched = "me=$$; (until grep -q 'T (stopped)' /proc/$me/status; do :; done; echo waited) & \
                   dd if=/dev/zero of=/kept/big bs=1M count=100 2>/dev/null; wait; exit 7";
    assert_eq!(run(watched).await, (7, "waited".into()));
    assert_eq!(run("echo quick").await, (0, "quick".into()));
    assert_eq!(run("kill -9 $$").await.0, 137);
    host.remove_volume("podnest-test-disk").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scanner_without_enough_memory_says_so() {
    let _one = ONE.lock().await;
    let host = local();
    let dockerfile =
        "FROM busybox:1.37\nCOPY --chmod=755 trivy /bin/trivy\nENTRYPOINT [\"trivy\"]\n";
    let killed = ("trivy", "#!/bin/sh\nexit 137\n".as_bytes());
    let image = Image::build("podnest-test-scanner", dockerfile, &[killed]);
    let scanner = Scanner { host: &host, image: &image.0 };
    let why = scanner.prepare().await.unwrap_err().public_message();
    assert!(why.contains("ran out of memory") && why.contains("Free some memory"), "{why}");
    let why = scanner.look(Files::OfImage(image.0.clone())).await.unwrap_err().public_message();
    assert!(why.contains("too large for a check"), "{why}");
    scanner.clean_up().await.unwrap();
}

/// The right to read by handle would reach all files of the server, also those that are not mounted.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_apart_gets_no_right_that_reaches_the_server() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let running = Container::start("busybox:1.37", "none");
    for (files, rights) in [(Some(running.0.as_str()), "[DAC_OVERRIDE]"), (None, "[]")] {
        let apart = Apart { volume: "podnest-test-rights".into(), ..apart("sleep 60", files) };
        let look = async {
            loop {
                let found = Command::new("docker")
                    .args(["inspect", "-f", "{{.HostConfig.CapAdd}} {{.HostConfig.CapDrop}}"])
                    .arg(&apart.name)
                    .output();
                let found = found.unwrap();
                if found.status.success() {
                    break String::from_utf8(found.stdout).unwrap().trim().to_owned();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let found = tokio::select! {
            ended = host.run_apart(&apart) => panic!("{ended:?}"),
            found = look => found,
        };
        assert_eq!(found, format!("{rights} [ALL]"));
        // Stopped halfway, and wanted again at once.
        let again = Apart { command: vec!["true".into()], ..apart };
        assert_eq!(host.run_apart(&again).await.unwrap().exit_code, 0);
        let slow = Apart { command: vec!["sleep".into(), "60".into()], ..again.clone() };
        let slow = Apart { limit: Duration::from_secs(1), ..slow };
        let why = host.run_apart(&slow).await.unwrap_err().public_message();
        assert!(why.contains("did not end in 1 seconds"), "{why}");
        assert_eq!(docker(&["ps", "-aq", "--filter", &format!("name={}", again.name)]), "");
    }
    host.remove_volume("podnest-test-rights").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_crash_left_of_a_program_apart_can_be_removed() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let name = new_id("podnest-test-left");
    let label = "dev.podnest.part=apart";
    docker(&[
        "create",
        "--name",
        &name,
        "--label",
        label,
        "-v",
        "podnest-test-left:/kept",
        "busybox:1.37",
    ]);
    host.remove(&name).await.unwrap();
    assert_eq!(docker(&["ps", "-aq", "--filter", &format!("name={name}")]), "");
    docker(&["volume", "rm", "podnest-test-left"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn known_holes_in_running_apps_are_found_and_nothing_stays_behind() {
    let _one = ONE.lock().await;
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    // What pip leaves behind, for a version with holes that are long known.
    let django = Image::build(
        "podnest-test-app",
        "FROM busybox:1.37\nCOPY METADATA /usr/lib/python3/site-packages/Django-2.0.dist-info/METADATA\n",
        &[("METADATA", b"Metadata-Version: 2.1\nName: Django\nVersion: 2.0\n")],
    );
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        let home = environment(&cx, &team).await;
        let shop = app(&cx, &team, &home, "Shop").await;
        let tool = app(&cx, &team, &home, "Tool").await;
        app(&cx, &team, &home, "Not running").await;
        let _shop = Container::start(&django.0, &shop);
        let _tool = Container::start("busybox:1.37", &tool);
        let (engine, scanner) = (engine(&cx), Image::scanner());
        let never = std::future::pending::<()>;
        scan_with(&engine, &host, &scanner.0, LOCAL_SERVER, never()).await.unwrap();

        let report = read_images(cx.db.read(), LOCAL_SERVER).await.unwrap().unwrap();
        let [shop, tool] = &report.apps[..] else { panic!("{report:?}") };
        assert_eq!((shop.name.as_str(), shop.known, &shop.problem), ("Shop", true, &None));
        assert!(shop.critical > 0 && shop.fixable > 0, "{shop:?}");
        let worst = &shop.worst[0];
        assert_eq!((worst.severity, worst.program.as_str()), (Severity::Critical, "Django"));
        assert!(worst.fixed_in.is_some());
        assert_eq!((tool.name.as_str(), tool.known, tool.critical), ("Tool", false, 0));

        let left = docker(&["ps", "-aq", "--filter", "name=podnest-image-scan"]);
        let list = docker(&["volume", "ls", "-q", "--filter", "name=podnest-image-scan"]);
        assert_eq!((left.as_str(), list.as_str()), ("", ""));
        assert_eq!(docker(&["images", "-q", &scanner.0]), "");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_apps_needs_no_scanner() {
    let _one = ONE.lock().await;
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        run(&cx, &team.owner, ScanImages { server_id: LOCAL_SERVER.into() }).await.unwrap();
        let work = Work::new(engine(&cx));
        loop {
            work.look().await.unwrap();
            let job = jobs::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
            if matches!(job.state, JobState::Done | JobState::Failed) {
                assert_eq!(job.error, None);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let report = read_images(cx.db.read(), LOCAL_SERVER).await.unwrap().unwrap();
        assert_eq!(report.apps, []);
    })
    .await;
}

async fn check_deploys(cx: &Cx, team: &Team, on: bool) {
    let values = [(BLOCK_DEPLOYS.to_owned(), on.into())].into();
    run(cx, &team.owner, ChangeSettings { values }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_with_a_critical_hole_is_refused_only_if_the_owner_wants_that() {
    let _one = ONE.lock().await;
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let django = |version: &str| {
        let metadata = format!("Metadata-Version: 2.1\nName: Django\nVersion: {version}\n");
        let dockerfile = "FROM busybox:1.37\nCOPY METADATA /usr/lib/python3/site-packages/Django.dist-info/METADATA\n";
        Image::build("podnest-test-app", dockerfile, &[("METADATA", metadata.as_bytes())])
    };
    let (old, new) = (django("2.0"), django("99.0"));
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        let (engine, scanner) = (engine(&cx), Image::scanner());
        // Switched off it does nothing at all, not even look whether the image is there.
        assert_eq!(
            allow(&engine, &host, LOCAL_SERVER, "podnest-test-nothing").await.unwrap(),
            None
        );
        check_deploys(&cx, &team, true).await;

        let why =
            allow_with(&host, &scanner.0, LOCAL_SERVER, &old.0).await.unwrap_err().public_message();
        assert!(why.contains("Django 2.0 (CVE-"), "{why}");
        assert_eq!(allow_with(&host, &scanner.0, LOCAL_SERVER, &new.0).await.unwrap(), None);
        // It could not be checked, so it goes on, and the log says why.
        let log = allow_with(&host, &scanner.0, LOCAL_SERVER, "podnest-test-nothing")
            .await
            .unwrap()
            .unwrap();
        assert!(log.contains("not checked"), "{log}");

        // The list stays for the next deploy, and goes when nobody needs it any more.
        let list = || docker(&["volume", "ls", "-q", "--filter", "name=podnest-image-scan"]);
        let never = std::future::pending::<()>;
        scan_with(&engine, &host, &scanner.0, LOCAL_SERVER, never()).await.unwrap();
        assert_eq!(list(), "podnest-image-scan");
        check_deploys(&cx, &team, false).await;
        scan_with(&engine, &host, &scanner.0, LOCAL_SERVER, never()).await.unwrap();
        assert_eq!(list(), "");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_apart_that_ends_while_docker_makes_it_leaves_nothing() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let mut names = vec![];
    for limit in 1..=60 {
        let volume = "podnest-test-cut-off".to_owned();
        let one = Apart { limit: Duration::from_millis(limit), volume, ..apart("sleep 60", None) };
        host.run_apart(&one).await.unwrap_err();
        names.push(one.name);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let there = docker(&["ps", "-a", "--format", "{{.Names}}"]);
    let left: Vec<_> = names.iter().filter(|name| there.contains(name.as_str())).collect();
    let count = left.len();
    for name in left {
        docker(&["rm", "-f", name]);
    }
    docker(&["volume", "rm", "podnest-test-cut-off"]);
    assert_eq!(count, 0, "of {}", names.len());
}
