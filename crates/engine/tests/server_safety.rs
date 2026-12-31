//! Firewall, SSH, Fail2ban and updates on a stand-in server with its own systemd. Needs Docker.

use std::{
    net::SocketAddr,
    path::Path,
    process::Command,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use podnest_actions::{
    Cx,
    areas::{
        server_safety::{
            self, ChangeServerSafety, LookAtServer, NamedPort, PendingKind, Protocol, Report, Step,
        },
        servers::{AddServer, SaveHostKey},
    },
    run,
    testing::Team,
};
use podnest_core::{Config, Result, Secret, new_id};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::{Host, LocalHost},
    routes::Caddy,
    server_safety::{Here, Safety, Shell, sign_in_again},
    servers::{Login, SshHost, first_contact},
    work::Work,
};
use tokio::{
    net::TcpStream,
    time::{sleep, timeout},
};

const IMAGE: &str = "podnest-test-safety-machine";
const WEB: u16 = 9000;

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A whole server in a container, removed at the end.
struct Server(String);

impl Server {
    async fn start() -> Self {
        static BUILT: OnceLock<()> = OnceLock::new();
        BUILT.get_or_init(|| {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/safety_machine");
            docker(&["build", "-q", "-t", IMAGE, folder.to_str().unwrap()]);
        });
        let server = Self(new_id("podnest-test-safety"));
        let own = ["--privileged", "--cgroupns=private", "--tmpfs=/run", "--tmpfs=/tmp"];
        let name = ["run", "-d", "--name", &server.0];
        docker(&[&name[..], &own, &[IMAGE]].concat());
        server.wait().await;
        server
    }

    async fn restart(&self) {
        docker(&["restart", &self.0]);
        self.wait().await;
    }

    async fn wait(&self) {
        let since = Instant::now();
        while !(self.answers(22).await && self.answers(WEB).await) {
            assert!(since.elapsed() < Duration::from_secs(60), "the server does not start");
            sleep(Duration::from_millis(200)).await;
        }
    }

    fn address(&self) -> String {
        let ip = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}";
        docker(&["inspect", "-f", ip, &self.0])
    }

    /// Asks from outside, over the network.
    async fn answers(&self, port: u16) -> bool {
        let address: SocketAddr = format!("{}:{port}", self.address()).parse().unwrap();
        matches!(timeout(Duration::from_secs(1), TcpStream::connect(address)).await, Ok(Ok(_)))
    }

    async fn host(&self, key: &str) -> SshHost {
        let host = self.address();
        let login = Login {
            port: 22,
            user: "root".into(),
            private_key: Secret::from(docker(&["exec", &self.0, "cat", key]) + "\n"),
            host_key: first_contact(&host, 22).await.unwrap(),
            host,
        };
        SshHost::new(login, &Config::from_env().unwrap()).unwrap()
    }

    /// The way Podnest looks after another server.
    async fn over_ssh(&self) -> Safety {
        Safety::new(Shell::There(self.host("/podnest").await.into())).unwrap()
    }

    /// The way it looks after its own.
    fn from_inside(&self) -> Safety {
        Safety::new(Shell::Here(Here::container(&self.0))).unwrap()
    }

    /// Not in the second of an earlier change, which would not count as after it.
    async fn owner_signs_in(&self) {
        sleep(Duration::from_millis(1100)).await;
        // It has no Docker, but signs in before it finds out.
        self.host("/owner").await.disk().await.ok();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-fv", &self.0]).output().ok();
    }
}

async fn change(safety: &Safety, step: Step) -> Result<()> {
    safety.change(&new_id("job"), &step).await
}

fn firewall(ports: &[u16]) -> Step {
    let named = |port: &u16| NamedPort { protocol: Protocol::Tcp, port: *port };
    Step::Firewall { on: true, ports: ports.iter().map(named).collect() }
}

async fn report(safety: &Safety) -> Report {
    safety.report(1).await.unwrap()
}

fn reason(result: Result<()>) -> String {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "conflict", "{error}");
    error.public_message()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_says_what_is_open() {
    let server = Server::start().await;
    for safety in [server.over_ssh().await, server.from_inside()] {
        let report = report(&safety).await;
        assert!(report.system.starts_with("Debian GNU/Linux 12"), "{report:?}");
        assert!(report.can_change && report.can_update && report.updates.known, "{report:?}");
        assert_eq!((report.ssh.ports.as_slice(), report.ssh.passwords), (&[22][..], Some(true)));
        assert_eq!(report.ssh.root_login.as_deref(), Some("yes"));
        let open: Vec<_> = report.open.iter().map(|one| (one.port, one.by.as_str())).collect();
        assert_eq!(open, [(22, "sshd"), (WEB, "python3")]);
        assert!(!report.firewall.on && !report.guard.on && report.pending.is_none(), "{report:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_firewall_that_nobody_keeps_takes_itself_back() {
    let server = Server::start().await;
    let safety = server.over_ssh().await.keep_within(6);
    change(&safety, firewall(&[])).await.unwrap();
    assert!(!server.answers(WEB).await && server.answers(22).await);
    let now = report(&safety).await;
    assert_eq!(now.pending.unwrap().kind, PendingKind::Firewall);
    assert!(now.open.iter().any(|one| one.port == WEB && one.closed), "{:?}", now.open);
    assert!(reason(change(&safety, firewall(&[])).await).contains("still waits"));

    sleep(Duration::from_secs(8)).await;
    assert!(server.answers(WEB).await);
    let now = report(&safety).await;
    assert!(!now.firewall.on && now.pending.is_none(), "{now:?}");
    assert!(reason(change(&safety, Step::Keep).await).contains("time was over"));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_firewall_that_was_kept_is_there_after_a_restart() {
    let server = Server::start().await;
    let safety = server.over_ssh().await;
    change(&safety, firewall(&[])).await.unwrap();
    sleep(Duration::from_millis(2100)).await;
    // The connection from before the change proves nothing.
    assert!(reason(change(&safety, Step::Keep).await).contains("sign in to the server"));
    let host = server.host("/podnest").await;
    let again = Safety::new(sign_in_again(&host, &Config::from_env().unwrap()).await.unwrap());
    change(&again.unwrap(), Step::Keep).await.unwrap();

    change(&safety, firewall(&[WEB])).await.unwrap();
    assert!(server.answers(WEB).await);
    server_restarts_without_web(&server).await;
    let safety = server.over_ssh().await;
    let now = report(&safety).await;
    assert!(now.firewall.on && now.firewall.ports.is_empty() && now.pending.is_none(), "{now:?}");
    assert!(!server.answers(WEB).await && server.answers(22).await);

    change(&safety, Step::Firewall { on: false, ports: vec![] }).await.unwrap();
    assert!(server.answers(WEB).await);
    server.restart().await;
    assert!(!report(&server.over_ssh().await).await.firewall.on);
}

async fn server_restarts_without_web(server: &Server) {
    docker(&["restart", &server.0]);
    let since = Instant::now();
    // Taking back is one of the last things that happen at the start.
    let waits = || docker(&["exec", &server.0, "sh", "-c", "ls /var/lib/podnest-safety"]);
    while !server.answers(22).await || waits().contains("pending") {
        assert!(since.elapsed() < Duration::from_secs(60), "it does not take itself back");
        sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_are_switched_off_only_with_a_key_that_works() {
    let server = Server::start().await;
    let safety = server.over_ssh().await;
    // Podnest's own key works, but the owner does not have it.
    let off = || Step::Passwords { on: false };
    assert!(reason(change(&safety, off()).await).contains("locked out"));
    assert_eq!(report(&safety).await.ssh.working_keys, []);

    server.owner_signs_in().await;
    assert_eq!(report(&safety).await.ssh.working_keys[0].user, "root");
    change(&safety, off()).await.unwrap();
    let now = report(&safety).await;
    assert_eq!((now.ssh.passwords, now.ssh.managed), (Some(false), true));
    assert_eq!(now.pending.unwrap().kind, PendingKind::Passwords);
    server.over_ssh().await.report(1).await.unwrap();
    assert!(reason(change(&safety, Step::Keep).await).contains("your SSH key"));
    server.owner_signs_in().await;
    change(&safety, Step::Keep).await.unwrap();
    server.restart().await;
    let safety = server.over_ssh().await;
    assert_eq!(report(&safety).await.ssh.passwords, Some(false));

    change(&safety, Step::Passwords { on: true }).await.unwrap();
    assert_eq!(report(&safety).await.ssh.passwords, Some(true));

    // A key that was removed does not count, although it worked before.
    docker(&["exec", &server.0, "cp", "/podnest.pub", "/root/.ssh/authorized_keys"]);
    assert!(reason(change(&safety, off()).await).contains("locked out"));
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_that_the_servers_own_settings_allow_are_noticed() {
    let server = Server::start().await;
    let own = "printf 'Match User root\\n PasswordAuthentication yes\\n' >>/etc/ssh/sshd_config";
    docker(&["exec", &server.0, "sh", "-c", own]);
    server.owner_signs_in().await;
    let safety = server.from_inside();
    let said = reason(change(&safety, Step::Passwords { on: false }).await);
    assert!(said.contains("settings of its own"), "{said}");
    let now = report(&safety).await;
    assert!(now.ssh.passwords == Some(true) && !now.ssh.managed && now.pending.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn on_podnests_own_server_only_the_owners_sign_in_counts() {
    let server = Server::start().await;
    let safety = server.from_inside();
    server.owner_signs_in().await;
    change(&safety, firewall(&[])).await.unwrap();
    assert!(!server.answers(WEB).await);
    assert!(reason(change(&safety, Step::Keep).await).contains("open a new terminal"));
    server.owner_signs_in().await;
    change(&safety, Step::Keep).await.unwrap();
    let now = report(&safety).await;
    assert!(now.firewall.on && now.pending.is_none());
    assert!(reason(change(&safety, Step::TakeBack).await).contains("No change waits"));
}

#[tokio::test(flavor = "multi_thread")]
async fn fail2ban_blocks_and_lets_in_again() {
    let server = Server::start().await;
    let safety = server.over_ssh().await;
    change(&safety, Step::Guard { on: true }).await.unwrap();
    docker(&["exec", &server.0, "fail2ban-client", "set", "sshd", "banip", "198.51.100.7"]);
    let address = "198.51.100.7".parse().unwrap();
    let now = report(&safety).await;
    assert!(now.guard.on && now.guard.blocked == [address], "{:?}", now.guard);
    change(&safety, Step::Unblock { address }).await.unwrap();
    assert!(reason(change(&safety, Step::Unblock { address }).await).contains("not blocked"));
    // Podnest itself is never blocked.
    let ignored = docker(&["exec", &server.0, "fail2ban-client", "get", "sshd", "ignoreip"]);
    assert!(ignored.lines().count() >= 4, "{ignored}");
    change(&safety, Step::Guard { on: false }).await.unwrap();
    assert!(!report(&safety).await.guard.on);
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_updates_never_restart_the_server() {
    let server = Server::start().await;
    let safety = server.from_inside();
    change(&safety, Step::AutomaticUpdates { on: true }).await.unwrap();
    assert!(report(&safety).await.updates.automatic);
    let restart = "Unattended-Upgrade::Automatic-Reboot \"false\";";
    let dump = ["exec", &server.0, "apt-config", "dump", "Unattended-Upgrade::Automatic-Reboot"];
    assert_eq!(docker(&dump), restart);
    change(&safety, Step::AutomaticUpdates { on: false }).await.unwrap();
    assert!(!report(&safety).await.updates.automatic);
}

/// Ordered by a person, done by engine, and read by `web`.
#[tokio::test(flavor = "multi_thread")]
async fn it_all_works_through_the_queue() {
    let server = Server::start().await;
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        let Login { host, private_key, host_key, .. } =
            server.host("/podnest").await.login().clone();
        let add = AddServer::new(None, "Second", host, 22, "root", Some(private_key)).unwrap();
        let id = add.id().to_owned();
        run(&cx, &team.owner, add).await.unwrap();
        run(&cx, &team.owner, SaveHostKey { id: id.clone(), host_key }).await.unwrap();

        let work = work(&cx);
        let look = LookAtServer { server_id: id.clone(), refresh: false };
        run(&cx, &team.owner, look).await.unwrap();
        assert_eq!(finish(&cx, &work).await, None);
        let read = async || server_safety::read(cx.db.read(), &id).await.unwrap().unwrap();
        assert!(read().await.system.starts_with("Debian"));

        let order = async |step| {
            let change = ChangeServerSafety { server_id: id.clone(), step };
            run(&cx, &team.owner, change).await.unwrap();
            finish(&cx, &work).await
        };
        assert_eq!(order(firewall(&[])).await, None);
        assert!(read().await.pending.is_some());
        // Podnest signs in once more by itself, but in the same second that would not count.
        sleep(Duration::from_millis(1100)).await;
        assert_eq!(order(Step::Keep).await, None);
        let now = read().await;
        assert!(now.firewall.on && now.pending.is_none(), "{now:?}");
        assert_eq!(order(Step::Firewall { on: false, ports: vec![] }).await, None);

        docker(&["exec", &server.0, "systemctl", "stop", "fail2ban"]);
        let nobody = Step::Unblock { address: "192.0.2.1".parse().unwrap() };
        let problem = order(nobody).await.expect("it fails");
        assert!(problem.contains("not blocked"), "{problem}");
        docker(&["exec", &server.0, "sh", "-c", "rm -r /var/lib/podnest-safety"]);
    })
    .await;
}

fn work(cx: &Cx) -> Work {
    let config = Config::from_env().unwrap();
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config));
    let caddy = Caddy::new("/nowhere/admin.sock");
    // Nothing is built here, so its container is never started.
    let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
    Work::new(Arc::new(Engine::new(cx.clone(), config, host, caddy, builder)))
}

/// Works until nothing is due, and tells why the last job failed.
async fn finish(cx: &Cx, work: &Work) -> Option<String> {
    let since = Instant::now();
    loop {
        work.look().await.unwrap();
        let all = jobs::Entity::find()
            .filter(jobs::Column::RunAt.lte(cx.clock.now_ms()))
            .order_by_desc(jobs::Column::Id)
            .all(cx.db.read())
            .await
            .unwrap();
        if all.iter().all(|job| matches!(job.state, JobState::Done | JobState::Failed)) {
            return all[0].error.clone();
        }
        assert!(since.elapsed() < Duration::from_secs(100), "still open: {all:?}");
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_is_asked_for_twice_is_made_once() {
    let server = Server::start().await;
    let safety = server.from_inside();
    let id = new_id("job");
    safety.change(&id, &firewall(&[])).await.unwrap();
    // A second one would be refused, because the first still waits.
    safety.change(&id, &firewall(&[])).await.unwrap();
    change(&safety, Step::TakeBack).await.unwrap();
    assert!(!report(&safety).await.firewall.on);
}
