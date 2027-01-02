//! Firewall, SSH, Fail2ban and updates on stand-in servers. Needs Docker.
//!
//! Most of it needs a server with its own systemd, so a privileged container. Those tests run only
//! when somebody asks for them: scripts/test.sh -p podnest-engine --test server_safety -- --ignored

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
            self, ChangeServerSafety, LookAtServer, NamedPort, PendingKind, Protocol, Report,
            SetDailyLook, Step,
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
    host::{Host, LocalHost, Task},
    routes::Caddy,
    server_safety::{Safety, Shell, let_swarm_in, sign_in_again},
    servers::{Login, SshHost, first_contact},
    work::Work,
};
use tokio::{
    io::AsyncReadExt,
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

fn build() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/safety_machine");
        docker(&["build", "-q", "-t", IMAGE, folder.to_str().unwrap()]);
    });
}

/// A server in a container, removed at the end.
struct Server(String);

impl Server {
    /// A whole one with systemd. Its container is privileged.
    async fn start() -> Self {
        build();
        let server = Self(new_id("podnest-test-safety"));
        let own = ["--privileged", "--cgroupns=private", "--tmpfs=/run", "--tmpfs=/tmp"];
        let name = ["run", "-d", "--name", &server.0];
        docker(&[&name[..], &own, &[IMAGE]].concat());
        server.wait().await;
        server
    }

    /// Only SSH, in an ordinary container without extra rights. Its journal is what sshd writes.
    async fn only_ssh() -> Self {
        build();
        let server = Self(new_id("podnest-test-safety"));
        let start = "cp /sshd-journal /usr/local/sbin/journalctl; mkdir -p /run/sshd; \
                     exec /usr/sbin/sshd -D -E /journal";
        docker(&["run", "-d", "--name", &server.0, IMAGE, "sh", "-c", start]);
        let since = Instant::now();
        while !server.answers(22).await {
            assert!(since.elapsed() < Duration::from_secs(60), "SSH does not start");
            sleep(Duration::from_millis(100)).await;
        }
        server
    }

    /// Plays systemd for a server that has none: it runs a change at once, sets no timer, and says
    /// that a unit is `/load-state`. apt only writes down that it was called.
    fn pretend_systemd(&self) {
        let script = r#"mkdir -p /run/systemd/system && cd /usr/local/sbin && echo loaded >/load-state
            printf '#!/bin/sh\ncase "$*" in *LoadState*) cat /load-state ;; *is-active*) exit 3 ;; esac\n' >systemctl
            printf '#!/bin/sh\ncase "$*" in *--on-active*) exit 0 ;; esac\nwhile [ "$1" != sh ]; do shift; done\nexec "$@"\n' >systemd-run
            printf '#!/bin/sh\necho "$*" >>/apt.log\n' >apt-get
            chmod +x systemctl systemd-run apt-get"#;
        docker(&["exec", &self.0, "sh", "-c", script]);
    }

    fn has(&self, path: &str) -> bool {
        let test = ["exec", &self.0, "test", "-e", path];
        Command::new("docker").args(test).status().unwrap().success()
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
        let ip = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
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
            via: None,
            host,
        };
        SshHost::new(login, &Config::from_env().unwrap()).unwrap()
    }

    /// The way Podnest looks after another server.
    async fn over_ssh(&self) -> Safety {
        Safety::new(Shell::There(self.host("/podnest").await.into())).unwrap()
    }

    /// This machine's Docker, for which this container is the server itself.
    fn own_host(&self) -> LocalHost {
        let first = docker(&["inspect", "-f", "{{.State.Pid}}", &self.0]).parse().unwrap();
        LocalHost::from_env(&Config::from_env().unwrap()).unwrap().with_first_process(first)
    }

    /// The way it looks after its own.
    fn inside(&self) -> Safety {
        Safety::new(Shell::Here(Arc::new(self.own_host()))).unwrap()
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
#[ignore = "needs privileged containers"]
async fn a_report_says_what_is_open() {
    let server = Server::start().await;
    for safety in [server.over_ssh().await, server.inside()] {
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
#[ignore = "needs privileged containers"]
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
#[ignore = "needs privileged containers"]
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
#[ignore = "needs privileged containers"]
async fn a_server_that_no_container_reaches_says_so() {
    let host = LocalHost::from_env(&Config::from_env().unwrap()).unwrap();
    // No process has this number, so stepping into it fails as on a machine that forbids it.
    let safety = Safety::new(Shell::Here(Arc::new(host.with_first_process(4_194_305)))).unwrap();
    for why in [
        reason(safety.report(1).await.map(drop)),
        reason(change(&safety, firewall(&[])).await),
        reason(change(&safety, Step::InstallUpdates { docker: false }).await),
    ] {
        assert!(why.contains("Podnest cannot get from its container to this server"), "{why}");
        assert!(why.contains("nsenter: can't open '/proc/4194305/"), "{why}");
    }
}

/// Writes down who gets through with ESP and on the ports of a Docker Swarm.
const LISTEN: &str = r#"
import socket, threading
def hear(name, s):
    while True:
        if s.type == socket.SOCK_STREAM: s.accept()[0].close(); who = "tcp"
        else: who = s.recvfrom(100)[1][0]
        print(name, who, flush=True)
kinds = [("esp", socket.SOCK_RAW, 50, 0), ("udp7946", socket.SOCK_DGRAM, 0, 7946), ("udp4789", socket.SOCK_DGRAM, 0, 4789),
         ("tcp2377", socket.SOCK_STREAM, 0, 2377), ("tcp7946", socket.SOCK_STREAM, 0, 7946)]
for name, kind, protocol, port in kinds:
    s = socket.socket(socket.AF_INET, kind, protocol)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("0.0.0.0", port))
    if kind == socket.SOCK_STREAM: s.listen()
    threading.Thread(target=hear, args=(name, s)).start()
"#;
const SPEAK: &str = r#"
import socket, sys
to = sys.argv[1]
socket.socket(socket.AF_INET, socket.SOCK_RAW, 50).sendto(b"0123456789abcdef", (to, 0))
for port in (7946, 4789): socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b"hi", (to, port))
for port in (2377, 7946):
    try: socket.create_connection((to, port), 1).close()
    except OSError: pass
"#;

impl Server {
    /// What `self` hears when `other` tries everything that a Docker Swarm uses.
    fn hears(&self, other: &Self) -> Vec<String> {
        // /run is empty after a restart, so an old number never ends another program.
        let stop = "[ ! -f /run/ear ] || { kill $(cat /run/ear); while kill -0 $(cat /run/ear) 2>/dev/null; \
                    do sleep 0.1; done; }";
        docker(&["exec", &self.0, "sh", "-c", stop]);
        let listen = "echo $$ >/run/ear; exec python3 -c \"$0\" >/heard 2>&1";
        docker(&["exec", "-d", &self.0, "sh", "-c", listen, LISTEN]);
        let ready =
            "until ss -Hltn | grep -q :7946 && ss -Hltn | grep -q :2377; do sleep 0.1; done";
        docker(&["exec", &self.0, "timeout", "10", "sh", "-c", ready]);
        docker(&["exec", &other.0, "python3", "-c", SPEAK, &self.address()]);
        let heard =
            docker(&["exec", &self.0, "sh", "-c", "sleep 0.5; cut -d' ' -f1 /heard | sort"]);
        heard.lines().map(str::to_owned).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn the_firewall_lets_in_only_servers_of_the_same_swarm() {
    let (server, friend) = (Server::start().await, Server::start().await);
    let stranger = Server::start().await;
    let all = ["esp", "tcp2377", "tcp7946", "udp4789", "udp7946"];
    assert_eq!(server.hears(&stranger), all, "so this test can find a hole");
    let swarm = [friend.address().parse().unwrap(), "2001:db8::7".parse().unwrap()];
    let nobody: [String; 0] = [];
    // Without encryption, nothing for containers gets in, because its sender can be faked.
    let safe = ["esp", "tcp2377", "tcp7946", "udp7946"];

    // It counts for a firewall that is switched on later, also while that waits to be kept.
    let shell = shell_of(&server);
    let_swarm_in(&shell, &swarm).await.unwrap();
    let safety = server.over_ssh().await;
    change(&safety, firewall(&[])).await.unwrap();
    assert_eq!(server.hears(&friend), safe);
    assert_eq!(server.hears(&stranger), nobody);
    assert!(!server.answers(WEB).await && server.answers(22).await);

    // Somebody else's turn, while it waits.
    let_swarm_in(&shell, &[stranger.address().parse().unwrap()]).await.unwrap();
    assert_eq!(server.hears(&friend), nobody);
    assert_eq!(server.hears(&stranger), safe);
    let there = Shell::There(server.host("/podnest").await.into());
    let_swarm_in(&there, &swarm).await.unwrap();
    server.owner_signs_in().await;
    change(&safety, Step::Keep).await.unwrap();
    assert_eq!(server.hears(&stranger), nobody);

    server_restarts_without_web(&server).await;
    assert_eq!(server.hears(&friend), safe);
    assert_eq!(server.hears(&stranger), nobody);

    // Without the Swarm, the firewall is as it was.
    let_swarm_in(&shell_of(&server), &[]).await.unwrap();
    assert_eq!(server.hears(&friend), nobody);
    assert!(!server.answers(WEB).await && server.answers(22).await);

    // One that was kept before Podnest knew about Swarms.
    // Beside it lies a new one that was never switched on, and must not be now.
    let old = "sed -i /swarm/d /etc/podnest-safety/firewall.nft; \
               echo 'delete table inet podnest_safety' >/var/lib/podnest-safety/firewall.new";
    docker(&["exec", &server.0, "sh", "-c", old]);
    let_swarm_in(&shell_of(&server), &swarm).await.unwrap();
    assert_eq!(server.hears(&friend), safe);
    assert_eq!(server.hears(&stranger), nobody);
    assert!(!server.answers(WEB).await && server.answers(22).await);
    // After a restart it can have another address.
    let safety = server.over_ssh().await;
    change(&safety, Step::Firewall { on: false, ports: vec![] }).await.unwrap();
    assert!(server.answers(WEB).await);
}

/// After a restart the server has another first process.
fn shell_of(server: &Server) -> Shell {
    Shell::Here(Arc::new(server.own_host()))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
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
#[ignore = "needs privileged containers"]
async fn passwords_that_the_servers_own_settings_allow_are_noticed() {
    let server = Server::start().await;
    let own = "printf 'Match User root\\n PasswordAuthentication yes\\n' >>/etc/ssh/sshd_config";
    docker(&["exec", &server.0, "sh", "-c", own]);
    server.owner_signs_in().await;
    let safety = server.inside();
    let said = reason(change(&safety, Step::Passwords { on: false }).await);
    assert!(said.contains("settings of its own"), "{said}");
    let now = report(&safety).await;
    assert!(now.ssh.passwords == Some(true) && !now.ssh.managed && now.pending.is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn on_podnests_own_server_only_the_owners_sign_in_counts() {
    let server = Server::start().await;
    let safety = server.inside();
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

/// Scheduled commands and the terminal use the same way in.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn what_was_started_on_podnests_own_server_ends_with_its_container() {
    let server = Server::start().await;
    let host = server.own_host();
    let shell = |script: &str| ["sh", "-c", script].map(str::to_owned).to_vec();
    let sleeps = || docker(&["exec", &server.0, "sh", "-c", "pgrep -fxc 'sleep 4321' || true"]);
    let left = || docker(&["ps", "-aq", "--filter", "label=dev.podnest.task=job"]);

    let command = shell("sleep 4321 & hostname; sleep 4321");
    let mut output = host.run_on_server(Task::Job, &command).await.unwrap();
    until("the job starts", || sleeps() == "2").await;
    docker(&["rm", "-f", &left()]);
    assert_eq!(sleeps(), "0");
    let mut said = String::new();
    output.read_to_string(&mut said).await.unwrap();
    // The name of the server, not of the small container.
    assert_eq!(said.trim(), docker(&["exec", &server.0, "hostname"]));

    let terminal = host.make_on_server(Task::Terminal, &command).await.unwrap();
    assert_eq!(sleeps(), "0", "it runs before somebody starts it");
    docker(&["start", &terminal]);
    until("the terminal starts", || sleeps() == "2").await;
    docker(&["rm", "-f", &terminal]);
    assert_eq!(sleeps(), "0");

    // One that ends by itself leaves no container.
    let mut output = host.run_on_server(Task::Job, &shell("echo done")).await.unwrap();
    said.clear();
    output.read_to_string(&mut said).await.unwrap();
    assert_eq!(said, "done\n");
    until("the container goes", || left().is_empty()).await;
}

async fn until(what: &str, is_so: impl Fn() -> bool) {
    let since = Instant::now();
    while !is_so() {
        assert!(since.elapsed() < Duration::from_secs(20), "not in time: {what}");
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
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

/// A network whose addresses do not count as private, because CrowdSec never blocks those.
struct Outside(String);

impl Outside {
    fn new(server: &Server) -> Self {
        let net = Self(new_id("podnest-test-safety"));
        docker(&["network", "create", "--subnet", "198.51.100.0/24", &net.0]);
        docker(&["network", "connect", "--ip", "198.51.100.10", &net.0, &server.0]);
        net
    }

    /// Tries to sign in this many times from `address`. Returns what the last try said.
    fn attack(&self, address: &str, tries: u32) -> String {
        // ssh waits for ever when the block comes just after it was connected.
        let ssh = "timeout 8 ssh -o ConnectTimeout=3 -o StrictHostKeyChecking=no -o BatchMode=yes";
        let script = format!(
            "for i in $(seq {tries}); do said=$({ssh} user$i@198.51.100.10 true 2>&1); \
             [ $? != 124 ] || said='timed out'; done; echo \"$said\" | tail -1"
        );
        let from = ["run", "--rm", "--network", &self.0, "--ip", address];
        docker(&[&from[..], &[IMAGE, "sh", "-c", &script]].concat())
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        let force = ["network", "disconnect", "-f", &self.0];
        let ids = docker(&["ps", "-aq", "--filter", &format!("network={}", self.0)]);
        for id in ids.lines() {
            Command::new("docker").args(force).arg(id).output().ok();
        }
        Command::new("docker").args(["network", "rm", &self.0]).output().ok();
    }
}

/// Needs Debian's package server.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn crowdsec_blocks_an_attacker_and_sends_nothing() {
    let server = Server::start().await;
    let outside = Outside::new(&server);
    let tables = || docker(&["exec", &server.0, "nft", "list", "tables"]);
    let before = tables();
    let safety = server.over_ssh().await;
    assert!(reason(change(&safety, Step::CrowdSec { on: false }).await).contains("did not switch"));
    change(&safety, Step::CrowdSec { on: true }).await.unwrap();
    let now = report(&safety).await;
    assert!(now.crowdsec.on && !now.crowdsec.other && now.crowdsec.blocked.is_empty());
    assert!(now.open.iter().all(|one| [22, WEB].contains(&one.port)), "{:?}", now.open);
    let account = "cat /etc/crowdsec/online_api_credentials.yaml /var/log/crowdsec.log";
    let said = docker(&["exec", &server.0, "sh", "-c", account]);
    assert!(said.contains("Central API disabled") && !said.contains("login:"), "{said}");

    let (attacker, address) = ("198.51.100.77", "198.51.100.77".parse().unwrap());
    assert!(outside.attack(attacker, 8).contains("Permission denied"));
    let since = Instant::now();
    while !outside.attack(attacker, 1).contains("timed out") {
        assert!(since.elapsed() < Duration::from_secs(40), "the attacker still gets through");
    }
    assert!(outside.attack("198.51.100.78", 1).contains("Permission denied"));
    // Podnest itself still gets in, also over a new connection.
    let safety = server.over_ssh().await;
    assert_eq!(report(&safety).await.crowdsec.blocked, [address]);

    change(&safety, Step::Unblock { address }).await.unwrap();
    assert!(reason(change(&safety, Step::Unblock { address }).await).contains("not blocked"));
    let since = Instant::now();
    while !outside.attack(attacker, 1).contains("Permission denied") {
        assert!(since.elapsed() < Duration::from_secs(40), "the address is still blocked");
    }

    // On again with a new key, after a restart, and then off.
    change(&safety, Step::CrowdSec { on: true }).await.unwrap();
    server.restart().await;
    let safety = server.over_ssh().await;
    until("CrowdSec starts", || tables().contains("crowdsec")).await;
    assert!(report(&safety).await.crowdsec.on);
    change(&safety, Step::CrowdSec { on: false }).await.unwrap();
    assert_eq!(tables(), before);
    let now = report(&safety).await.crowdsec;
    assert!(!now.on && !now.other, "{now:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn crowdsec_of_somebody_else_is_left_alone() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    let safety = server.over_ssh().await;
    // This stand-in offers no CrowdSec, like an older Ubuntu.
    docker(&["exec", &server.0, "ln", "-s", "/bin/true", "/usr/local/sbin/apt-cache"]);
    let why = reason(change(&safety, Step::CrowdSec { on: true }).await);
    assert!(why.contains("comes with Debian 12"), "{why}");
    assert!(!server.has("/etc/crowdsec"));

    // One that fails to install leaves nothing behind.
    let script = r#"rm /usr/local/sbin/apt-cache && cd /usr/local/sbin
        printf '#!/bin/sh\necho "  Candidate: 1.4.6-6"\n' >apt-cache
        printf '#!/bin/sh\ncase "$*" in *install*) exit 100 ;; esac\n' >apt-get
        chmod +x apt-cache apt-get"#;
    docker(&["exec", &server.0, "sh", "-c", script]);
    let why = reason(change(&safety, Step::CrowdSec { on: true }).await);
    assert!(why.contains("could not be installed"), "{why}");
    assert!(!server.has("/etc/crowdsec") && !report(&safety).await.crowdsec.other);

    // Half of one that was installed does not keep running, and stays ours.
    let script = r#"cd /usr/local/sbin
        sed -i '2i echo "$*" >>/tmp/services' systemctl
        printf '#!/bin/sh\ncase "$*" in *install*) ln -s /bin/true /usr/bin/cscli; exit 100 ;; esac\n' >apt-get"#;
    docker(&["exec", &server.0, "sh", "-c", script]);
    let why = reason(change(&safety, Step::CrowdSec { on: true }).await);
    assert!(why.contains("could not be installed"), "{why}");
    let services = docker(&["exec", &server.0, "cat", "/tmp/services"]);
    for name in ["crowdsec-firewall-bouncer", "crowdsec"] {
        let stop = format!("-q disable --now {name}");
        assert!(services.lines().any(|line| line == stop), "{services}");
    }
    assert!(!report(&safety).await.crowdsec.other);
    docker(&["exec", &server.0, "rm", "-r", "/usr/bin/cscli", "/etc/crowdsec"]);

    // The program, only the part that blocks, and only the settings of a removed one.
    let empty = "printf '#!/bin/sh\\n' >$0 && chmod +x $0";
    let account = "mkdir /etc/crowdsec && echo login >$0";
    for (make, path) in [
        (empty, "/usr/bin/cscli"),
        (empty, "/usr/bin/crowdsec-firewall-bouncer"),
        (account, "/etc/crowdsec/online_api_credentials.yaml"),
    ] {
        docker(&["exec", &server.0, "sh", "-c", make, path]);
        let before = docker(&[
            "exec",
            &server.0,
            "sh",
            "-c",
            "find /etc/crowdsec -type f -exec cat {} + 2>&1; true",
        ]);
        assert!(report(&safety).await.crowdsec.other, "{path}");
        for on in [true, false] {
            reason(change(&safety, Step::CrowdSec { on }).await);
        }
        let after = docker(&[
            "exec",
            &server.0,
            "sh",
            "-c",
            "find /etc/crowdsec -type f -exec cat {} + 2>&1; true",
        ]);
        assert_eq!(before, after, "{path}");
        docker(&["exec", &server.0, "rm", path]);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs privileged containers"]
async fn automatic_updates_never_restart_the_server() {
    let server = Server::start().await;
    let safety = server.inside();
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
async fn looks_and_changes_go_through_the_queue() {
    let server = Server::only_ssh().await;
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
        let found = server_safety::read(cx.db.read(), &id).await.unwrap().unwrap();
        assert!(found.system.starts_with("Debian") && !found.can_change, "{found:?}");

        // Without systemd every look of a day would fail, so nobody can order them.
        let daily = SetDailyLook { server_id: id.clone(), on: true };
        assert!(run(&cx, &team.owner, daily).await.is_err());

        // As if the server had lost its systemd since the last look.
        let tx = cx.db.begin_write().await.unwrap();
        let before = Report { can_change: true, ..found.clone() };
        server_safety::save(&tx, &id, &before).await.unwrap();
        tx.commit().await.unwrap();
        let change = ChangeServerSafety { server_id: id.clone(), step: firewall(&[]) };
        run(&cx, &team.owner, change).await.unwrap();
        let problem = finish(&cx, &work).await.expect("it fails");
        assert!(problem.contains("systemd"), "{problem}");
        // It looked again, so people see how the server is now.
        let now = server_safety::read(cx.db.read(), &id).await.unwrap().unwrap();
        assert!(!now.can_change);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daily_look_asks_the_server_for_new_versions() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    let asked = "/var/lib/podnest-safety/updates-checked";
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        docker(&["exec", &server.0, "rm", "-f", asked]);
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
        assert!(!server.has(asked));

        let daily = SetDailyLook { server_id: id.clone(), on: true };
        run(&cx, &team.owner, daily).await.unwrap();
        assert_eq!(finish(&cx, &work).await, None);
        assert!(server.has(asked));
        let found = server_safety::read(cx.db.read(), &id).await.unwrap().unwrap();
        assert!(found.updates.known, "{found:?}");
        assert!(server_safety::daily(cx.db.read(), &id).await.unwrap().is_some());
    })
    .await;
}

/// On Podnest's own server each look starts a container with full rights.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_cannot_take_itself_back_does_not_order_looks_without_end() {
    let server = Server::only_ssh().await;
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        let Login { host, private_key, host_key, .. } =
            server.host("/podnest").await.login().clone();
        let add = AddServer::new(None, "Second", host, 22, "root", Some(private_key)).unwrap();
        let id = add.id().to_owned();
        run(&cx, &team.owner, add).await.unwrap();
        run(&cx, &team.owner, SaveHostKey { id: id.clone(), host_key }).await.unwrap();
        let work = work(&cx);
        let now = cx.clock.now_ms() / 1000;
        for (until, later) in [(now - 60, 0), (now + 600, 1)] {
            let wait = format!(
                "mkdir -p /var/lib/podnest-safety; \
                 echo firewall 100 {until} >/var/lib/podnest-safety/pending"
            );
            docker(&["exec", &server.0, "sh", "-c", &wait]);
            let look = LookAtServer { server_id: id.clone(), refresh: false };
            run(&cx, &team.owner, look).await.unwrap();
            assert_eq!(finish(&cx, &work).await, None);
            let found = server_safety::read(cx.db.read(), &id).await.unwrap().unwrap();
            assert_eq!(found.pending.expect("it still waits").until, until * 1000);
            let waiting = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
            assert_eq!(waiting.all(cx.db.read()).await.unwrap().len(), later);
        }
    })
    .await;
}

/// While apt works or hangs, the change could not take itself back.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_long_starts_while_a_change_waits_to_be_kept() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    let safety = server.over_ssh().await;
    let pending = "/var/lib/podnest-safety/pending";
    let wait = format!("mkdir -p ${{0%/*}}; echo passwords 100 9999999999 >{pending}");
    docker(&["exec", &server.0, "sh", "-c", &wait, pending]);
    for step in [
        firewall(&[]),
        Step::Firewall { on: false, ports: vec![] },
        Step::Passwords { on: false },
        Step::Passwords { on: true },
        Step::Guard { on: true },
        Step::Guard { on: false },
        Step::CrowdSec { on: true },
        Step::CrowdSec { on: false },
        Step::AutomaticUpdates { on: true },
        Step::AutomaticUpdates { on: false },
        Step::InstallUpdates { docker: false },
    ] {
        let why = reason(change(&safety, step.clone()).await);
        assert!(why.contains("still waits for you"), "{step:?}: {why}");
    }
    // A look goes on, but does not ask for new versions.
    safety.refresh(&new_id("job")).await.unwrap();
    assert!(!server.has("/apt.log") && server.has(pending));

    docker(&["exec", &server.0, "rm", "-f", pending]);
    safety.refresh(&new_id("job")).await.unwrap();
    assert!(server.has("/apt.log"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_could_not_take_a_change_back_is_not_changed() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    server.owner_signs_in().await;
    let safety = server.over_ssh().await;
    docker(&["exec", &server.0, "sh", "-c", "echo bad-setting >/load-state"]);
    let why = reason(change(&safety, Step::Passwords { on: false }).await);
    assert!(why.contains("too old"), "{why}");
    let ssh = "/etc/ssh/sshd_config.d/00-podnest-safety.conf";
    assert!(!server.has(ssh) && !server.has("/var/lib/podnest-safety/pending"));
    docker(&["exec", &server.0, "sh", "-c", "echo loaded >/load-state"]);
    change(&safety, Step::Passwords { on: false }).await.unwrap();
    assert!(server.has(ssh) && server.has("/var/lib/podnest-safety/pending"));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_firewall_where_the_open_ports_are_unknown() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    docker(&["exec", &server.0, "sh", "-c", "rm -f $(which -a ss)"]);
    let why = reason(change(&server.over_ssh().await, firewall(&[])).await);
    assert!(why.contains("which ports are open"), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn docker_never_updates_itself() {
    let server = Server::only_ssh().await;
    server.pretend_systemd();
    change(&server.over_ssh().await, Step::AutomaticUpdates { on: true }).await.unwrap();
    let all = docker(&["exec", &server.0, "apt-config", "dump", "Unattended-Upgrade"]);
    for name in ["docker", "containerd", "runc"] {
        assert!(all.contains(&format!("Package-Blacklist:: \"{name}\"")), "{all}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_keys_that_help_the_owner_count() {
    let server = Server::only_ssh().await;
    let safety = server.over_ssh().await;
    let now = report(&safety).await;
    assert_eq!((now.ssh.ports.as_slice(), now.ssh.passwords), (&[22][..], Some(true)));
    assert_eq!(now.ssh.working_keys, [], "Podnest's own key counts");
    server.owner_signs_in().await;
    assert_eq!(report(&safety).await.ssh.working_keys[0].user, "root");

    // One that may run only one command.
    let keys = "{ cat /podnest.pub; printf 'command=\"backup\" '; cat /owner.pub; }";
    let save = format!("{keys} >/root/.ssh/authorized_keys");
    docker(&["exec", &server.0, "sh", "-c", &save]);
    assert_eq!(report(&safety).await.ssh.working_keys, []);
    docker(&["exec", &server.0, "cp", "/podnest.pub", "/root/.ssh/authorized_keys"]);
    assert_eq!(report(&safety).await.ssh.working_keys, []);
}

fn work(cx: &Cx) -> Work {
    let config = Config::from_env().unwrap();
    let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config));
    let caddy = Caddy::new("/nowhere/admin.sock".into());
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
#[ignore = "needs privileged containers"]
async fn a_change_that_is_asked_for_twice_is_made_once() {
    let server = Server::start().await;
    let safety = server.inside();
    let id = new_id("job");
    safety.change(&id, &firewall(&[])).await.unwrap();
    // A second one would be refused, because the first still waits.
    safety.change(&id, &firewall(&[])).await.unwrap();
    change(&safety, Step::TakeBack).await.unwrap();
    assert!(!report(&safety).await.firewall.on);
}
