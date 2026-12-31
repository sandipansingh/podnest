//! Servers over SSH, against a stand-in machine: a container with SSH and the docker command.
//!
//! Its Docker is the one of this computer, unless `PODNEST_TEST_SECOND_DOCKER` names the socket of
//! another one.

use std::{
    collections::BTreeMap,
    net::TcpListener,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, TryStreamExt};
use podnest_actions::{
    Cx, LOCAL_SERVER, Outcome,
    areas::servers::{
        AddServer, CheckServer, Credentials, OFFLINE, ONLINE, TrustNewKey, UpdateServer, WAITING,
        fingerprint,
    },
    run,
    testing::Team,
};
use podnest_core::{Config, ContainerSpec, Error, Mount, Secret, new_id};
use podnest_db::{
    Db,
    entities::{alerts, servers},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::{
    host::{ENVIRONMENT, Host, LocalHost, ServerUsage},
    monitoring::{self, Watch},
    network::{Reach, next_subnet},
    routes::{Caddy, Site, SiteTarget, Tls},
    servers::{Login, Places, Servers, SshHost, first_contact},
};
use tokio::io::AsyncReadExt;

const IMAGE: &str = "busybox:1.37";
const CADDY: &str = "caddy:2.11.9-alpine";
const MACHINE: &str = "podnest-test-machine";

fn second_docker() -> String {
    std::env::var("PODNEST_TEST_SECOND_DOCKER").unwrap_or("/var/run/docker.sock".into())
}

fn try_run(command: &mut Command) -> Result<String, String> {
    let out = command.output().expect("the docker command");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn docker(args: &[&str]) -> String {
    try_run(Command::new("docker").args(args)).unwrap_or_else(|e| panic!("docker {args:?}: {e}"))
}

/// The Docker of the stand-in machine.
fn there(args: &[&str]) -> Result<String, String> {
    try_run(Command::new("docker").arg("-H").arg(format!("unix://{}", second_docker())).args(args))
}

fn config() -> Config {
    Config::from_env().unwrap()
}

/// A machine with SSH, removed at the end.
struct Machine {
    name: String,
    port: u16,
}

impl Machine {
    /// `options` are for its SSH server, such as `AllowStreamLocalForwarding=no`.
    async fn start(options: &[&str]) -> Self {
        Self::start_with(options, &[]).await
    }

    /// `volumes` are for its container, such as `/here:/there`.
    async fn start_with(options: &[&str], volumes: &[String]) -> Self {
        static BUILT: OnceLock<()> = OnceLock::new();
        BUILT.get_or_init(|| {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/machine");
            docker(&["build", "-q", "-t", MACHINE, folder.to_str().unwrap()]);
            if docker(&["images", "-q", IMAGE]).is_empty() {
                docker(&["pull", "-q", IMAGE]);
            }
            if there(&["image", "inspect", IMAGE]).is_err() {
                there(&["pull", "-q", IMAGE]).unwrap();
            }
        });
        // Not a port that Docker picks, because that one changes when the machine restarts.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let machine = Self { name: format!("podnest-test-{}", new_id("machine")), port };
        let (publish, socket) =
            (format!("127.0.0.1:{port}:22"), format!("{}:/var/run/docker.sock", second_docker()));
        let mut args = vec!["run", "-d", "--name", &machine.name, "-p", &publish, "-v", &socket];
        args.extend(volumes.iter().flat_map(|volume| ["-v", volume]));
        args.push(MACHINE);
        args.extend(options.iter().flat_map(|option| ["-o", option]));
        // The first one counts.
        args.extend(["-o", "PermitRootLogin=prohibit-password"]);
        docker(&args);
        machine.wait().await;
        machine
    }

    async fn wait(&self) {
        for _ in 0..100 {
            if first_contact("127.0.0.1", self.port).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no SSH: {}", docker(&["logs", &self.name]));
    }

    /// Sends a signal to every open SSH connection, but not to the server that takes new ones.
    fn signal_connections(&self, signal: &str) {
        let script = format!(
            "for one in /proc/[0-9]*; do id=${{one#/proc/}}; [ $id != 1 ] && \
             grep -qs sshd $one/comm && kill -{signal} $id; done; true"
        );
        docker(&["exec", &self.name, "sh", "-c", &script]);
    }

    async fn login(&self, user: &str) -> Login {
        Login {
            host: "127.0.0.1".into(),
            port: self.port,
            user: user.into(),
            private_key: Secret::from(docker(&["exec", &self.name, "cat", "/client"]) + "\n"),
            host_key: first_contact("127.0.0.1", self.port).await.unwrap(),
        }
    }

    async fn host(&self, user: &str) -> SshHost {
        SshHost::new(self.login(user).await, &config()).unwrap()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-fv", &self.name]).output().ok();
    }
}

/// An environment on the second machine, removed at the end.
struct Env(String);

impl Env {
    async fn new(host: &dyn Host) -> Self {
        let id = new_id("env");
        for _ in 0..200 {
            match host.ensure_network(&id, &next_subnet(&taken(), Reach::Internet).unwrap()).await {
                Ok(()) => return Self(id),
                // Another test took it in between.
                Err(Error::Conflict { .. }) => {}
                Err(error) => panic!("{error}"),
            }
        }
        panic!("no free range");
    }

    fn spec(&self, name: &str, script: &str) -> ContainerSpec {
        ContainerSpec {
            name: format!("{name}-{}", &self.0[self.0.len() - 10..]),
            image: IMAGE.into(),
            command: Some(vec!["sh".into(), "-c".into(), script.into()]),
            environment_id: self.0.clone(),
            aliases: vec![name.into()],
            env: BTreeMap::from([("GREETING".into(), Secret::from("hello"))]),
            memory_mb: 64,
            ..Default::default()
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let label = format!("label={ENVIRONMENT}={}", self.0);
        for (list, remove) in [
            (vec!["ps", "-aq"], vec!["rm", "-fv"]),
            (vec!["network", "ls", "-q"], vec!["network", "rm"]),
        ] {
            let list = [list, vec!["--filter", &label]].concat();
            for id in there(&list).unwrap_or_default().lines() {
                there(&[remove.clone(), vec![id]].concat()).ok();
            }
        }
    }
}

fn taken() -> Vec<String> {
    let ids = there(&["network", "ls", "-q"]).unwrap();
    let format = "{{range .IPAM.Config}}{{.Subnet}} {{end}}";
    let ranges = ids.lines().map(|id| there(&["network", "inspect", "-f", format, id]));
    ranges
        .flat_map(|range| {
            range.unwrap_or_default().split_whitespace().map(str::to_owned).collect::<Vec<_>>()
        })
        .collect()
}

/// Sends an image from this computer and runs it there, as a deploy does.
async fn runs_an_app(host: &dyn Host) {
    let mut save = tokio::process::Command::new("docker");
    let mut save = save.args(["save", IMAGE]).stdout(Stdio::piped()).spawn().unwrap();
    let tar = save.stdout.take().unwrap();
    let image = host.load_image(Box::pin(tar)).await.unwrap();
    assert!(save.wait().await.unwrap().success());

    let env = Env::new(host).await;
    let script =
        "mkdir /www; echo $GREETING > /www/index.html; echo started; exec httpd -f -p 8080 -h /www";
    let spec = ContainerSpec { image, ..env.spec("web", script) };
    let id = host.start(&spec).await.unwrap();
    assert!(there(&["inspect", &id]).is_ok());
    let state = host.state(&id).await.unwrap().unwrap();
    assert!(state.running && state.name == spec.name);
    assert!(host.list().await.unwrap().iter().any(|state| state.id == id));

    let mut logs = host.logs(&id, 0, true).await.unwrap();
    assert_eq!(logs.next().await.unwrap().unwrap().text, "started");
    let get = ["wget", "-qO-", "http://web:8080"].map(str::to_owned);
    let answer = host.exec(&id, &get).await.unwrap();
    assert_eq!((answer.exit_code, answer.out.as_slice()), (0, &b"hello\n"[..]));
    let big = ["head", "-c", "20000000", "/dev/zero"].map(str::to_owned);
    assert_eq!(host.exec(&id, &big).await.unwrap().out.len(), 20_000_000);

    let disk = host.disk().await.unwrap();
    assert!(disk.free_bytes > 0 && disk.free_bytes < disk.total_bytes, "{disk:?}");

    host.stop(&id, Duration::from_secs(1)).await.unwrap();
    // The stream ends together with the container.
    let rest = tokio::time::timeout(Duration::from_secs(10), logs.try_collect::<Vec<_>>()).await;
    rest.expect("the log ends").unwrap();
    host.remove(&id).await.unwrap();
    assert_eq!(host.state(&id).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_runs_on_a_second_machine() {
    let machine = Machine::start(&[]).await;
    runs_an_app(&machine.host("root").await).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_runs_without_the_root_user() {
    let machine = Machine::start(&["PermitRootLogin=no"]).await;
    runs_an_app(&machine.host("deploy").await).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_runs_where_ssh_forwards_nothing() {
    let machine = Machine::start(&["AllowStreamLocalForwarding=no", "AllowTcpForwarding=no"]).await;
    runs_an_app(&machine.host("root").await).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_without_sudo_is_explained() {
    let machine = Machine::start(&[]).await;
    let error = machine.host("nosudo").await.disk().await.unwrap_err();
    let message = error.public_message();
    assert!(message.contains("nosudo") && message.contains("sudo"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn another_machine_at_the_same_address_is_refused() {
    let machine = Machine::start(&[]).await;
    let other = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    let login = Login { host_key: other.into(), ..machine.login("root").await };
    let error = SshHost::new(login, &config()).unwrap().list().await.unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert!(error.public_message().contains("another key"), "{error}");
    assert!(!docker(&["logs", &machine.name]).contains("Accepted"), "it tried to sign in");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_sign_in_is_explained() {
    let machine = Machine::start(&["PermitRootLogin=no"]).await;
    let error = machine.host("root").await.list().await.unwrap_err();
    assert!(error.public_message().contains("does not let root sign in"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_not_there_is_explained() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    host.list().await.unwrap();
    docker(&["stop", "-t", "1", &machine.name]);
    let error = host.list().await.unwrap_err();
    assert!(error.public_message().contains("does not answer"), "{error}");

    docker(&["start", &machine.name]);
    machine.wait().await;
    host.list().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_goes_silent_does_not_hang_forever() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    host.list().await.unwrap();
    docker(&["pause", &machine.name]);
    let since = Instant::now();
    let failed = host.list().await.is_err();
    let took = since.elapsed();
    docker(&["unpause", &machine.name]);
    assert!(failed && took < Duration::from_secs(40), "{took:?}");
    host.list().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_log_that_nobody_reads_blocks_nothing() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    let env = Env::new(&host).await;
    let id = host
        .start(&env.spec("noisy", "exec yes a-long-line-that-fills-every-buffer"))
        .await
        .unwrap();
    let mut logs = host.logs(&id, 0, true).await.unwrap();
    logs.next().await.unwrap().unwrap();
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let state = tokio::time::timeout(Duration::from_secs(5), host.state(&id)).await;
        assert!(state.expect("an answer").unwrap().unwrap().running);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn many_requests_at_once_work() {
    // Without forwarding, SSH allows only 10 sessions on one connection.
    let machine = Machine::start(&["AllowStreamLocalForwarding=no"]).await;
    let host = machine.host("deploy").await;
    let lists = futures_util::future::join_all((0..30).map(|_| host.list())).await;
    for list in lists {
        list.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_cannot_use_the_home_of_the_ssh_user() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("deploy").await;
    let env = Env::new(&host).await;
    for source in ["/home/deploy/.ssh", "/home", "/root/.ssh", "/var/lib/podnest/x"] {
        let mount = Mount { source: source.into(), target: "/x".into(), read_only: true };
        let spec = ContainerSpec { mounts: vec![mount], ..env.spec("thief", "sleep 9") };
        assert_eq!(host.start(&spec).await.unwrap_err().code(), "invalid", "{source}");
    }
}

/// An install with one second server.
struct Install {
    cx: Cx,
    team: Team,
    servers: Servers,
    id: String,
    places: Places,
    _folder: tempfile::TempDir,
    machine: Machine,
}

impl Install {
    /// The server is added, but not checked yet.
    async fn new(db: Db, user: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        // The folder has the same path there. Its Docker runs on this computer, so a socket that a
        // container makes appears here.
        let shared = format!("{0}:{0}", folder.path().display());
        let machine = Machine::start_with(&[], &[shared]).await;
        // Its Docker may be shared with other tests, so the names and ports are its own.
        let place = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
        let places = Places {
            caddy: format!("{}-caddy", machine.name),
            network: format!("{}-network", machine.name),
            run: place("run"),
            data: place("data"),
            ports: "-p 127.0.0.1::80".into(),
            check_ports: String::new(),
        };
        if there(&["image", "inspect", CADDY]).is_err() {
            there(&["pull", "-q", CADDY]).unwrap();
        }
        let (cx, team) = Team::new(db).await;
        let key = machine.login(user).await.private_key;
        let add = AddServer::new(None, "Second", "127.0.0.1", machine.port.into(), user, Some(key));
        let id = add.as_ref().unwrap().id().to_owned();
        done(run(&cx, &team.owner, add.unwrap()).await);
        let local = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config()));
        let servers = Servers::new(cx.clone(), config(), local, Caddy::new("/nowhere".into()))
            .with_places(places.clone());
        Self { cx, team, servers, id, places, _folder: folder, machine }
    }

    async fn row(&self) -> servers::Model {
        let row = servers::Entity::find_by_id(&self.id).one(self.cx.db.read()).await;
        row.unwrap().unwrap()
    }

    /// Looks at all servers, and lets half a minute pass.
    async fn look(&self) -> String {
        self.servers.look().await.unwrap();
        self.team.clock.advance(Duration::from_secs(30));
        self.row().await.status
    }

    /// What monitoring says about the server being lost.
    async fn alerts(&self) -> Vec<AlertState> {
        let watch = Watch {
            db: &self.cx.db,
            clock: &*self.cx.clock,
            hosts: &self.servers,
            tls: Tls::Internal,
            apps_domain: None,
        };
        monitoring::check(&watch).await.unwrap();
        let rows = alerts::Entity::find()
            .filter(alerts::Column::ServerId.eq(&self.id))
            .filter(alerts::Column::Rule.eq("server.lost"));
        let rows = rows.all(self.cx.db.read()).await.unwrap();
        rows.into_iter().map(|alert| alert.state).collect()
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        there(&["rm", "-fv", &self.places.caddy]).ok();
        there(&["network", "rm", &self.places.network]).ok();
    }
}

fn done<T>(result: podnest_core::Result<Outcome<T>>) {
    assert!(matches!(result.unwrap(), Outcome::Done { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_server_is_set_up_and_serves_an_app() {
    both(|db| async move { serves_an_app(Install::new(db, "root").await).await }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_server_is_set_up_without_the_root_user() {
    both(|db| async move { serves_an_app(Install::new(db, "deploy").await).await }).await;
}

/// The whole way of an app to a second machine, except for the build.
async fn serves_an_app(install: Install) {
    assert_eq!(install.row().await.status, WAITING);
    let error = install.servers.host(&install.id).await.err().unwrap();
    assert!(error.public_message().contains("Check it first"), "{error}");

    install.servers.check(&install.id).await.unwrap();
    let row = install.row().await;
    assert_eq!((row.status.as_str(), row.last_seen_at.is_some()), (ONLINE, true));
    // Again, as after an update of the server.
    install.servers.check(&install.id).await.unwrap();

    let host = install.servers.host(&install.id).await.unwrap();
    let env = Env::new(&*host).await;
    let web =
        env.spec("web", "mkdir /www; echo hi > /www/index.html; exec httpd -f -p 8080 -h /www");
    let container = web.name.clone();
    host.start(&web).await.unwrap();

    let caddy = install.servers.caddy(&install.id).await.unwrap();
    caddy.join(&env.0).await.unwrap();
    let site = Site {
        host: "shop.test".into(),
        to: SiteTarget::App { environment_id: env.0.clone(), container, port: 8080 },
        headers: BTreeMap::new(),
    };
    caddy.apply(&[site], &Tls::Off).await.unwrap();
    let visit = [
        "exec",
        &install.places.caddy,
        "wget",
        "-qO-",
        "--header",
        "Host: shop.test",
        "http://127.0.0.1/",
    ];
    assert_eq!(there(&visit).unwrap(), "hi");

    // The site survives a restart of the server, without Podnest.
    there(&["restart", &install.places.caddy]).unwrap();
    let mut answer = Err(String::new());
    for _ in 0..50 {
        answer = there(&visit);
        if answer.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(answer.unwrap(), "hi");
    // Networks with a container in them cannot be removed.
    there(&["rm", "-fv", &install.places.caddy]).unwrap();
}

/// The machine is a container on this computer, so only made-up numbers show where they are from.
#[tokio::test]
async fn the_usage_is_that_of_the_other_server() {
    let folder = tempfile::tempdir().unwrap();
    let mut volumes = Vec::new();
    for (name, text) in [
        ("stat", "cpu  100 0 0 400 0 0 0 0 0 0\ncpu0 100 0 0 400 0 0 0 0 0 0\n"),
        ("meminfo", "MemTotal:  1000 kB\nMemFree:  100 kB\nMemAvailable:  600 kB\n"),
    ] {
        std::fs::write(folder.path().join(name), text).unwrap();
        volumes.push(format!("{}/{name}:/proc/{name}:ro", folder.path().display()));
    }
    let machine = Machine::start_with(&[], &volumes).await;
    let usage = machine.host("root").await.server_usage().await.unwrap();
    assert_eq!(
        usage,
        ServerUsage {
            cpu_busy_ns: 1_000_000_000,
            cpu_idle_ns: 4_000_000_000,
            memory_total_bytes: 1000 * 1024,
            memory_used_bytes: 400 * 1024,
        }
    );
}

/// A database's dump and its way back.
#[tokio::test]
async fn data_streams_in_and_out_of_a_container() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    let env = Env::new(&host).await;
    host.pull_image(IMAGE).await.unwrap();
    let mut spec = env.spec("db", "sleep 60");
    let volume = format!("{}-data", spec.name);
    spec.mounts = vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }];
    let id = host.start(&spec).await.unwrap();
    let usage = host.usage().await.unwrap();
    assert!(usage.iter().any(|one| one.id == id && one.memory_bytes > 0), "{usage:?}");

    let sh = |script: &str| ["sh", "-c", script].map(str::to_owned);
    let dump = vec![b'x'; 5_000_000];
    let input = Box::pin(std::io::Cursor::new(dump.clone()));
    let mut save = host.exec_stream(&id, &sh("cat > /data/dump"), Some(input)).await.unwrap();
    save.read_to_end(&mut Vec::new()).await.unwrap();
    let mut read = host.exec_stream(&id, &sh("cat /data/dump"), None).await.unwrap();
    let mut back = Vec::new();
    read.read_to_end(&mut back).await.unwrap();
    assert!(back == dump, "{} bytes came back", back.len());

    host.remove(&id).await.unwrap();
    host.remove_volume(&volume).await.unwrap();
    assert!(there(&["volume", "inspect", &volume]).is_err());
}

/// The rest of the dump is still on its way when SSH is lost, and the command itself ends well. Only
/// the missing end of the connection shows that something is missing.
#[tokio::test(flavor = "multi_thread")]
async fn half_a_dump_is_never_taken_for_a_whole_one() {
    // One way for each kind of tunnel to the other Docker.
    for user in ["root", "deploy"] {
        let machine = Machine::start(&[]).await;
        let host = machine.host(user).await;
        let env = Env::new(&host).await;
        let id = host.start(&env.spec("db", "sleep 60")).await.unwrap();
        let script = "echo first; while [ ! -e /go ]; do sleep 0.1; done; echo last; touch /done";
        let command = ["sh", "-c", script].map(str::to_owned);

        for stream in [true, false] {
            there(&["exec", &id, "rm", "-f", "/go", "/done"]).unwrap();
            let read = async {
                if !stream {
                    return host.exec(&id, &command).await.map(|output| output.out);
                }
                let mut all = Vec::new();
                host.exec_stream(&id, &command, None).await?.read_to_end(&mut all).await?;
                Ok(all)
            };
            let cut = async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                machine.signal_connections("STOP");
                there(&["exec", &id, "touch", "/go"]).unwrap();
                while there(&["exec", &id, "test", "-e", "/done"]).is_err() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                machine.signal_connections("KILL");
            };
            let (read, ()) = tokio::join!(read, cut);
            let error = read.expect_err("half a dump passed for a whole one");
            assert!(format!("{error:?}").contains("broke off"), "{error:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_server_is_reported() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        // Nobody has checked it yet, so nobody misses it.
        assert_eq!(install.look().await, WAITING);
        install.servers.check(&install.id).await.unwrap();
        assert_eq!(install.look().await, ONLINE);

        docker(&["stop", "-t", "1", &install.machine.name]);
        // One or two missed answers are no reason for an alarm.
        assert_eq!(install.look().await, ONLINE);
        assert_eq!(install.look().await, ONLINE);
        assert_eq!(install.look().await, OFFLINE);
        assert_eq!(install.look().await, OFFLINE);
        assert_eq!(install.alerts().await, [AlertState::Open]);
        let seen = install.row().await.last_seen_at;

        docker(&["start", &install.machine.name]);
        install.machine.wait().await;
        assert_eq!(install.look().await, ONLINE);
        assert!(install.row().await.last_seen_at > seen);
        assert_eq!(install.alerts().await, [AlertState::Closed]);

        // After an answer, counting starts again.
        docker(&["stop", "-t", "1", &install.machine.name]);
        assert_eq!(install.look().await, ONLINE);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_installed_again_needs_a_persons_yes() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        // The new installation has a new key.
        let script = "rm /etc/ssh/host_key*; ssh-keygen -q -t ed25519 -N '' -f /etc/ssh/host_key";
        docker(&["exec", &install.machine.name, "sh", "-c", script]);
        docker(&["restart", "-t", "1", &install.machine.name]);
        install.machine.wait().await;

        let error = install.servers.check(&install.id).await.unwrap_err();
        assert!(error.public_message().contains("another key"), "{error}");
        let old = Credentials::open(&install.cx.secrets, &install.row().await).unwrap().host_key;
        assert!(error.public_message().contains(&fingerprint(&old.unwrap()).unwrap()), "{error}");
        let new = first_contact("127.0.0.1", install.machine.port).await.unwrap();
        let fingerprint = fingerprint(&new).unwrap();
        // The person can compare it with what the server itself says.
        assert!(error.public_message().contains(&fingerprint), "{error}");
        let trust = TrustNewKey { id: install.id.clone(), fingerprint };
        done(run(&install.cx, &install.team.owner, trust).await);
        assert_eq!(install.row().await.status, WAITING);
        install.servers.check(&install.id).await.unwrap();
        assert_eq!(install.row().await.status, ONLINE);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_address_is_used_at_once() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        let before = install.servers.host(&install.id).await.unwrap();
        assert!(Arc::ptr_eq(&before, &install.servers.host(&install.id).await.unwrap()));

        let id = install.id.clone();
        let edit = UpdateServer { id, username: Some("nosudo".into()), ..Default::default() };
        done(run(&install.cx, &install.team.owner, edit).await);
        let error = install.servers.host(&install.id).await.unwrap().disk().await.unwrap_err();
        assert!(error.public_message().contains("nosudo"), "{error}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_port_is_named() {
    let machine = Machine::start(&[]).await;
    let mut places = Places { caddy: new_id("never"), ..Default::default() };
    // Its SSH server listens on 22.
    places.check_ports = "22".into();
    let host = SshHost::with_places(machine.login("root").await, &config(), places).unwrap();
    let error = host.set_up().await.unwrap_err();
    assert!(error.public_message().contains("Port 22"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_local_server_is_looked_at_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let local = |socket: &str| Arc::new(LocalHost::new(socket.into(), &config()));
        let servers =
            |socket| Servers::new(cx.clone(), config(), local(socket), Caddy::new("/x".into()));
        let status = async || {
            let row = servers::Entity::find_by_id(LOCAL_SERVER).one(cx.db.read()).await;
            row.unwrap().unwrap().status
        };
        servers("/var/run/docker.sock").look().await.unwrap();
        assert_eq!(status().await, ONLINE);
        let broken = servers("/nowhere/docker.sock");
        for _ in 0..3 {
            broken.look().await.unwrap();
            team.clock.advance(Duration::from_secs(30));
        }
        assert_eq!(status().await, OFFLINE);
        done(run(&cx, &team.owner, CheckServer { id: LOCAL_SERVER.into() }).await);
    })
    .await;
}
