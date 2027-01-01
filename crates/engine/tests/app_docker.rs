//! Ports of the server, config files, folders of the server and Docker options of apps. They need
//! Docker.

mod world;

use std::{
    fs::Permissions,
    io::{Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::RESTORE,
        deploys::{ResumeDeploys, Rollback, StartApp, StopApp, UndoDeploy, Waking, wake},
        ports::{self, PortProtocol, SetPorts, WantedPort},
        request_logs::SetRequestLogs,
        services::ChangeService,
        volumes::{AddServerFolder, CreateFile, CreateVolume, DeleteVolume, WriteConfigFile},
    },
};
use podnest_core::Secret;
use podnest_db::{
    entities::jobs,
    kinds::DeployState,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{EntityTrait, sea_query::Expr},
    testing::both,
};
use podnest_engine::{compose::lock, repair::repair};
use serde_json::json;
use tokio::time::{sleep, timeout};
use world::{World, docker, run, runs};

/// Its website is on $PORT. It also answers on 7000, and on 7001 over UDP. There busybox's `nc -k`
/// would answer only the first one who asks, so it starts again each time. Without `-s` it answers
/// nobody on a machine that has IPv6.
const GAME: &str = "FROM busybox:1.37\nCOPY . /app\nCMD nc -lk -p 7000 -e cat /app/www/index.html & \
                    while :; do nc -u -l -s 0.0.0.0 -p 7001 -e cat /app/www/index.html; done & \
                    exec httpd -f -p $PORT -h /app/www\n";

fn free_port() -> u16 {
    TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
}

fn ask(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    (!text.is_empty()).then_some(text)
}

fn ask_udp(port: u16) -> Option<String> {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    socket.send_to(b"hello", ("127.0.0.1", port)).unwrap();
    let mut buffer = [0; 100];
    let read = socket.recv(&mut buffer).ok()?;
    Some(String::from_utf8_lossy(&buffer[..read]).into_owned())
}

/// The app may not answer yet in the first moment. Whatever answers must be the right version.
fn expect(ask: impl Fn() -> Option<String>, text: &str) {
    let start = Instant::now();
    loop {
        match ask() {
            Some(answer) => return assert_eq!(answer, text),
            None => assert!(start.elapsed() < Duration::from_secs(30), "no answer"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A folder of the server that every user can read, as the app may not be its owner.
fn films() -> tempfile::TempDir {
    let folder = tempfile::Builder::new().prefix("films").tempdir_in("/var/tmp").unwrap();
    std::fs::set_permissions(folder.path(), Permissions::from_mode(0o755)).unwrap();
    folder
}

fn open(app: &str, ports: &[(u16, u16, PortProtocol)]) -> SetPorts {
    let port = |&(server, container, protocol)| WantedPort {
        container,
        server: Some(server),
        protocol,
        ..Default::default()
    };
    SetPorts { service_id: app.into(), ports: ports.iter().map(port).collect() }
}

#[test]
fn only_the_live_version_has_the_ports() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("game").await;
        let push = |text: &str| app.push(&[("Dockerfile", GAME), ("www/index.html", text)]);
        let (tcp, udp) = (free_port(), free_port());
        push("version one");
        let one = app.deploy().await.id;
        // A running app gets them at once.
        let both = [(tcp, 7000, PortProtocol::Tcp), (udp, 7001, PortProtocol::Udp)];
        world.act(open(&app.id, &both)).await;
        world.finish().await;
        expect(|| ask(tcp), "version one");
        expect(|| ask_udp(udp), "version one");

        push("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready);
        expect(|| ask(tcp), "version two");
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        // One that does not work never takes them.
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD exit 1\n")]);
        assert_eq!(app.deploy().await.state, DeployState::Failed);
        expect(|| ask(tcp), "version two");

        world.act(Rollback { deploy_id: one.clone() }).await;
        world.finish().await;
        expect(|| ask(tcp), "version one");
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        // Also when a person removed the container.
        docker(&["rm", "-f", &one]);
        repair(&world.engine).await.unwrap();
        world.finish().await;
        expect(|| ask(tcp), "version one");

        world.act(open(&app.id, &[])).await;
        world.finish().await;
        assert_eq!(ask(tcp), None);
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    }));
}

/// Another container asks the server at its address in Docker's network, so it is a stranger there.
fn ask_from_outside(port: u16) -> String {
    let ask =
        format!("nc -w 3 $(ip route | awk '/default/ {{ print $3 }}') {port} </dev/null || true");
    docker(&["run", "--rm", "busybox:1.37", "sh", "-c", &ask])
}

#[test]
fn a_port_can_be_closed_to_everyone_but_the_server() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("game").await;
        app.push(&[("Dockerfile", GAME), ("www/index.html", "hello")]);
        let id = app.deploy().await.id;
        let port = free_port();
        let everyone = open(&app.id, &[(port, 7000, PortProtocol::Tcp)]);
        let mut local = everyone.clone();
        local.ports[0].local_only = true;
        // Each change counts at once, without a new version.
        for (wanted, outside) in [(&everyone, "hello"), (&local, ""), (&everyone, "hello")] {
            world.act(wanted.clone()).await;
            world.finish().await;
            expect(|| ask(port), "hello");
            assert_eq!(ask_from_outside(port), outside);
            assert_eq!(app.live().await.as_ref(), Some(&id));
        }

        world.act(local).await;
        world.finish().await;
        app.push(&[("Dockerfile", GAME), ("www/index.html", "next")]);
        app.deploy().await;
        expect(|| ask(port), "next");
        assert_eq!(ask_from_outside(port), "");

        // What runs already is left alone: nothing about it is new.
        let started =
            || docker(&["ps", "-q", "--no-trunc", "--filter", &format!("publish={port}")]);
        let before = started();
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(started(), before);
    }));
}

/// An address on the server's own network card, such as one that a VPN makes.
struct Vpn(&'static str);

impl Vpn {
    fn on(&self) {
        Self::ip("add", self.0);
    }

    fn off(&self) {
        Self::ip("del", self.0);
    }

    fn ip(what: &str, address: &str) {
        let address = format!("{address}/32");
        let own = ["run", "--rm", "--network", "host", "--cap-add", "NET_ADMIN", "busybox:1.37"];
        docker(&[&own[..], &["ip", "address", what, &address, "dev", "lo"]].concat());
    }
}

impl Drop for Vpn {
    fn drop(&mut self) {
        let (this, address) = (self.0, format!("{}/32", self.0));
        let own = ["run", "--rm", "--network", "host", "--cap-add", "NET_ADMIN", "busybox:1.37"];
        let end = ["ip", "address", "del", &address, "dev", "lo"];
        // Mostly the test has taken it away already.
        let ended = std::process::Command::new("docker").args(own).args(end).output();
        ended.unwrap_or_else(|error| panic!("{this}: {error}"));
    }
}

fn ask_at(address: &str, port: u16) -> Option<String> {
    let mut stream = TcpStream::connect((address, port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    (!text.is_empty()).then_some(text)
}

#[test]
fn a_port_is_open_only_at_the_address_of_a_vpn() {
    run(async {
        let world = World::new().await;
        let app = world.app("game").await;
        app.push(&[("Dockerfile", GAME), ("www/index.html", "hello")]);
        let id = app.deploy().await.id;
        let (vpn, port) = (Vpn("100.127.83.7"), free_port());
        vpn.on();
        let mut wanted = open(&app.id, &[(port, 7000, PortProtocol::Tcp)]);
        wanted.ports[0].address = Some(vpn.0.parse().unwrap());
        world.act(wanted).await;
        world.finish().await;
        expect(|| ask_at(vpn.0, port), "hello");
        let closed = || {
            assert_eq!(ask(port), None);
            assert_eq!(ask_from_outside(port), "");
        };
        closed();

        // The server starts again, and Docker is there before the VPN.
        let problem = async || ports::problem(world.cx.db.read(), &app.id).await.unwrap();
        docker(&["stop", "-t", "0", &id]);
        vpn.off();
        let early = std::process::Command::new("docker").args(["start", &id]).output().unwrap();
        assert!(!early.status.success());
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "hello".into()));
        let said = problem().await.unwrap();
        assert!(said.contains(vpn.0) && said.contains("VPN"), "{said}");
        closed();
        // It does not restart each minute while the address is away.
        let started = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &id]);
        let before = started();
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(started(), before);

        vpn.on();
        repair(&world.engine).await.unwrap();
        world.finish().await;
        expect(|| ask_at(vpn.0, port), "hello");
        assert_eq!(problem().await, None);
        closed();
    });
}

/// A version with many errors is replaced by the one before, without a person.
#[test]
fn the_ports_go_back_with_the_version() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("game").await;
        app.set("undo_on_errors", json!(true)).await;
        world.act(SetRequestLogs { service_id: app.id.clone(), on: true }).await;
        let port = free_port();
        world.act(open(&app.id, &[(port, 7000, PortProtocol::Tcp)])).await;
        let push = |text: &str| app.push(&[("Dockerfile", GAME), ("www/index.html", text)]);
        push("version one");
        let one = app.deploy().await.id;
        push("version two");
        let two = app.deploy().await.id;
        expect(|| ask(port), "version two");

        world.act(UndoDeploy { deploy_id: two, back_to: one.clone(), why: "Errors.".into() }).await;
        world.finish().await;
        assert_eq!(app.live().await, Some(one));
        expect(|| ask(port), "version one");
    }));
}

#[test]
fn a_port_that_another_program_has_does_not_stop_the_app() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("game").await;
        let other = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = other.local_addr().unwrap().port();
        world.act(open(&app.id, &[(port, 7000, PortProtocol::Tcp)])).await;
        app.push(&[("Dockerfile", GAME), ("www/index.html", "hello")]);
        let row = app.deploy().await;
        assert_eq!(row.state, DeployState::Ready);
        assert_eq!(app.visit("/").await, (200, "hello".into()));
        let problem = async || ports::problem(world.cx.db.read(), &app.id).await.unwrap();
        assert!(problem().await.unwrap().contains(&port.to_string()), "{:?}", problem().await);
        let log = world.log(&row.id).await.join("\n");
        assert!(log.contains("runs without its ports"), "{log}");

        // It is left alone until the port is free.
        let started = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &row.id]);
        let before = started();
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(started(), before);
        drop(other);
        repair(&world.engine).await.unwrap();
        world.finish().await;
        expect(|| ask(port), "hello");
        assert_eq!(problem().await, None);
        assert_eq!(runs(&format!("ports_{}", app.id)), None);
    }));
}

#[test]
fn an_app_reads_its_config_file() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let new = CreateFile::new(&app.id, "Page", "/app/www/index.html", Secret::from("first"));
        let file = world.act(new).await.id;
        app.push_text("from Git");
        let one = app.deploy().await.id;
        assert_eq!(app.visit("/").await, (200, "first".into()));
        let write = ["exec", &one, "sh", "-c", "echo x > /app/www/index.html || echo refused"];
        assert!(docker(&write).contains("refused"));
        assert!(!docker(&["inspect", &one]).contains("first"));

        let content = Secret::from("second");
        world.act(WriteConfigFile { service_id: app.id.clone(), id: file, content }).await;
        app.deploy().await;
        assert_eq!(app.visit("/").await, (200, "second".into()));
        assert_eq!(runs(&format!("files_{}", app.id)), None);
    }));
}

/// The shell of Debian and Ubuntu keeps the signal to stop for itself, so the app would be killed.
#[test]
fn an_app_with_a_start_command_ends_well() {
    run(async {
        let world = World::new().await;
        let app = world.app("worker").await;
        app.set("reach", json!("nobody")).await;
        let script = "#!/bin/sh\ntrap 'echo bye; exit 0' TERM\necho \"A=$A in $PWD\"\n\
                      while :; do sleep 0.1; done\n";
        let dockerfile = "FROM debian:12-slim\nCOPY --chmod=755 work.sh /srv/work.sh\n";
        app.push(&[("Dockerfile", dockerfile), ("work.sh", script)]);
        for (command, says) in [
            ("/srv/work.sh", "A= in /"),
            ("A='1 2' sh /srv/work.sh 2>&1", "A=1 2 in /"),
            ("cd /srv && ./work.sh", "A= in /srv"),
        ] {
            app.set("start_command", json!(command)).await;
            let deploy = app.deploy().await;
            assert_eq!(deploy.state, DeployState::Ready, "{command}: {:?}", deploy.reason);
            world.act(StopApp { id: app.id.clone() }).await;
            let start = Instant::now();
            world.finish().await;
            assert!(start.elapsed() < Duration::from_secs(8), "{command}: {:?}", start.elapsed());
            assert_eq!(docker(&["logs", &deploy.id]), format!("{says}\nbye"), "{command}");
            world.act(StartApp { id: app.id.clone() }).await;
            world.finish().await;
        }
        // Too much for Podnest to add anything, so it runs as it was written.
        app.set("start_command", json!("B=2; A=$B; export A; /srv/work.sh | cat")).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        assert_eq!(docker(&["logs", &deploy.id]), "A=2 in /");
    });
}

/// Such as the image of Cloudflare's tunnel.
#[test]
fn an_image_without_a_shell_can_get_arguments() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let bare = "FROM scratch\nCOPY --from=busybox:1.37-musl /bin/busybox /busybox\n\
                    COPY www /www\nENTRYPOINT [\"/busybox\"]\nCMD [\"false\"]\n";
        app.push(&[("Dockerfile", bare), ("www/index.html", "hello")]);
        app.set("port", json!(8123)).await;
        app.set("start_command", json!("/busybox httpd -f")).await;
        let reason = app.deploy().await.reason.unwrap();
        assert!(reason.contains("has no shell"), "{reason}");

        let mut change = ChangeService::new(&app.id);
        change.settings.insert("start_command".into(), json!(null));
        change.settings.insert("start_arguments".into(), json!("httpd -f -p 8123 -h '/www'"));
        world.act(change).await;
        assert_eq!(app.deploy().await.reason, None);
        assert_eq!(app.visit("/").await, (200, "hello".into()));
    });
}

/// As Prometheus and Gitea do it. The lock is free again when the program ends.
const LOCKS: &str = "exec 9>/data/lock; flock -n 9 || { echo locked; exit 1; }; \
                     exec httpd -f -p $PORT -h /app/www";

#[test]
fn an_app_that_locks_its_files_can_stop_the_old_version_first() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        world.act(CreateVolume::new(&app.id, "Data", "/data")).await;
        app.set("start_command", json!(LOCKS)).await;
        app.push_text("one");
        let one = app.deploy().await;
        assert_eq!(one.reason, None);

        app.push_text("two");
        let reason = app.deploy().await.reason.unwrap();
        assert!(reason.contains("locked") && reason.contains("Stop the old version"), "{reason}");
        assert_eq!(app.visit("/").await, (200, "one".into()));

        app.set("stop_first", json!(true)).await;
        let two = app.deploy().await;
        assert_eq!(two.reason, None);
        assert_eq!(app.visit("/").await, (200, "two".into()));
        assert_ne!(runs(&one.id), Some(true));

        // One that does not work only takes the place for a moment.
        app.set("start_command", json!("exit 3")).await;
        let broken = app.deploy().await;
        assert!(broken.reason.unwrap().contains("exit code 3"));
        assert_eq!(app.live().await, Some(two.id.clone()));
        assert_eq!(app.visit("/").await, (200, "two".into()));
        assert_eq!(runs(&broken.id), None);

        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
        assert_ne!(runs(&two.id), Some(true));

        // Going back paused automatic deploys, so a new one could not stay. Nothing stops for it.
        app.set("start_command", json!(LOCKS)).await;
        let waits = app.deploy().await;
        assert!(waits.reason.unwrap().contains("paused"));
        assert_eq!(docker(&["inspect", "-f", "{{.RestartCount}}", &one.id]), "0");
        // A visit to an earlier version starts nothing either.
        wake(&world.cx, &world.service(&app.id).await, &two.id).await.unwrap();
        world.finish().await;
        assert_ne!(runs(&two.id), Some(true));
        assert_eq!(app.visit("/").await, (200, "one".into()));
    }));
}

/// Repair looks every minute, so also between the start of a version and the moment it is live.
#[test]
fn repair_never_starts_the_old_version_beside_the_one_that_goes_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.set("stop_first", json!(true)).await;
        app.set("undo_on_errors", json!(true)).await;
        world.act(SetRequestLogs { service_id: app.id.clone(), on: true }).await;
        app.set("start_command", json!("sleep 4; exec httpd -f -p $PORT -h /app/www")).await;
        app.push_text("one");
        let one = app.deploy().await;
        app.push_text("two");
        let two = app.deploy().await;
        assert_eq!((one.reason, two.reason), (None, None));

        let between = async |new: &str, old: &str| {
            while runs(new) != Some(true) {
                sleep(Duration::from_millis(100)).await;
            }
            // It answers 4 seconds after its start, and repair waits up to 2 for the app.
            sleep(Duration::from_millis(2300)).await;
            let freeze = async {
                // Repair has saved what it had to. From now on, nobody can save what is live.
                sleep(Duration::from_millis(700)).await;
                let tx = world.cx.db.begin_write().await.unwrap();
                sleep(Duration::from_secs(5)).await;
                assert_eq!(app.live().await.as_deref(), Some(old));
                assert_ne!(runs(old), Some(true), "both run");
                // Also if repair came at another moment.
                let free = timeout(Duration::from_secs(1), lock(&app.id)).await;
                assert!(free.is_err(), "somebody could start the old version now");
                drop(tx);
            };
            let (repaired, ()) = tokio::join!(repair(&world.engine), freeze);
            repaired.unwrap();
        };
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        tokio::join!(world.finish(), between(&one.id, &two.id));
        assert_eq!(app.live().await, Some(one.id.clone()));

        // The newest one comes back with the automatic deploys.
        world.act(ResumeDeploys { service_id: app.id.clone(), publish_newest: true }).await;
        tokio::join!(world.finish(), between(&two.id, &one.id));
        assert_eq!(app.live().await, Some(two.id.clone()));

        let (bad, back_to) = (two.id.clone(), one.id.clone());
        world.act(UndoDeploy { deploy_id: bad, back_to, why: "Errors.".into() }).await;
        tokio::join!(world.finish(), between(&one.id, &two.id));
        assert_eq!(app.live().await, Some(one.id.clone()));
        assert_ne!(runs(&two.id), Some(true));
    }));
}

#[test]
fn a_script_in_a_config_file_can_be_the_start_command() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let script = "#!/bin/sh\nexec httpd -f -p $PORT -h /app/www\n";
        world.act(CreateFile::new(&app.id, "Start", "/start.sh", Secret::from(script))).await;
        world.act(CreateFile::new(&app.id, "Page", "/app/www/a.html", Secret::from("a"))).await;
        app.set("start_command", json!("/start.sh")).await;
        app.push_text("hello");
        let deploy = app.deploy().await;
        assert_eq!(deploy.reason, None);
        assert_eq!(app.visit("/").await, (200, "hello".into()));
        let modes =
            docker(&["exec", &deploy.id, "stat", "-c", "%a", "/start.sh", "/app/www/a.html"]);
        assert_eq!(modes, "755\n644");
    });
}

#[test]
fn folders_and_options_reach_docker() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("old");
        let old = app.deploy().await.id;
        let folder = films();
        std::fs::File::create(folder.path().join("film")).unwrap().write_all(b"cat").unwrap();
        let path = folder.path().to_str().unwrap();
        let films = AddServerFolder::new(&app.id, "Films", path, true, "/films");
        let films = world.act(films).await.id;
        let options = json!({
            "user": "0:0", "working_dir": "/app", "shm_mb": 32, "tmpfs": { "/cache": 8 },
            "read_only": true, "init": true, "stop_signal": "SIGINT", "stop_seconds": 3,
            "ulimits": { "nofile": { "soft": 2000, "hard": 3000 } },
            "sysctls": { "net.core.somaxconn": "777" }, "hosts": { "mail.test": "192.0.2.9" },
            "drop_rights": true, "keep_rights": ["NET_BIND_SERVICE"],
        });
        app.set("docker", options).await;
        app.push_text("hello");
        let id = app.deploy().await.id;
        assert_eq!(app.visit("/").await, (200, "hello".into()));
        let inside = |script: &str| docker(&["exec", &id, "sh", "-c", script]).trim().to_owned();
        assert_eq!(inside("cat /films/film"), "cat");
        assert_eq!(inside("touch /films/x 2>/dev/null || echo no"), "no");
        assert_eq!(inside("touch /x 2>/dev/null || echo no"), "no");
        assert_eq!(inside("touch /cache/x && pwd"), "/app");
        assert_eq!(inside("ulimit -n; cat /proc/sys/net/core/somaxconn"), "2000\n777");
        assert!(inside("cat /etc/hosts").contains("192.0.2.9"));
        assert_eq!(inside("df -m /dev/shm | tail -1 | awk '{print $2}'"), "32");
        // Only NET_BIND_SERVICE, the tenth bit.
        assert_eq!(inside("grep CapBnd /proc/1/status | cut -f 2"), "0000000000000400");
        let host = docker(&[
            "inspect",
            "-f",
            "{{.HostConfig.Init}} {{.HostConfig.Privileged}} \
                             {{.Config.StopSignal}}",
            &id,
        ]);
        assert_eq!(host.trim(), "true false SIGINT");

        // The owner of the install can go back to a version from before.
        world.act(Rollback { deploy_id: old.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "old".into()));
        assert_eq!(docker(&["exec", &old, "cat", "/films/film"]), "cat");
        // It is gone at once, without a new version.
        world.act(DeleteVolume { service_id: app.id.clone(), id: films }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "old".into()));
        let look = "cat /films/film 2>/dev/null || echo gone";
        assert_eq!(docker(&["exec", &old, "sh", "-c", look]).trim(), "gone");
    }));
}

/// Visitors must not start code that nobody with the right to the folder agreed to.
#[test]
fn a_visit_never_starts_a_version_older_than_a_server_folder() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("before");
        let before = app.deploy().await.id;
        let folder = films();
        let path = folder.path().to_str().unwrap();
        world.act(AddServerFolder::new(&app.id, "Films", path, false, "/films")).await;
        app.push_text("after");
        let after = app.deploy().await.id;
        app.push_text("live");
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!((runs(&before), runs(&after)), (Some(false), Some(false)));

        let service = world.service(&app.id).await;
        for id in [&before, &after] {
            assert_eq!(wake(&world.cx, &service, id).await.unwrap(), Waking::Soon);
            world.finish().await;
        }
        assert_eq!((runs(&before), runs(&after)), (Some(false), Some(true)));
    }));
}

/// A restore holds the lock of the app only in parts, so its files may be half.
#[test]
fn an_app_does_not_start_again_for_its_ports_during_a_restore() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("game").await;
        app.push(&[("Dockerfile", GAME), ("www/index.html", "hello")]);
        let id = app.deploy().await.id;
        let port = free_port();
        world.act(open(&app.id, &[(port, 7000, PortProtocol::Tcp)])).await;
        // Instead of the restart, a restore that engine did not finish.
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        let job = NewJob {
            kind: JobKind::Restore,
            payload: json!({ "handler": RESTORE }),
            server_id: LOCAL_SERVER.into(),
            group_key: Some(app.id.clone()),
            run_at_ms: i64::MAX,
        };
        enqueue(&tx, job).await.unwrap();
        let tries = jobs::Entity::update_many().col_expr(jobs::Column::Tries, Expr::value(1));
        tries.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let started = || docker(&["inspect", "-f", "{{.State.StartedAt}}", &id]);
        let before = started();
        repair(&world.engine).await.unwrap();
        assert_eq!(started(), before);

        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        repair(&world.engine).await.unwrap();
        expect(|| ask(port), "hello");
    }));
}
