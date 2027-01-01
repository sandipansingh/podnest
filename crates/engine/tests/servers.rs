//! Servers over SSH, against a stand-in machine.

mod machine;

use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{StreamExt, TryStreamExt};
use podnest_actions::{
    Actor, Cx, LOCAL_SERVER, Outcome,
    areas::{
        connections::CreateConnection,
        servers::{
            AddServer, ChangeServerKey, CheckServer, Credentials, OFFLINE, ONLINE, SaveHostKey,
            TrustNewKey, UpdateServer, WAITING,
            cloud::{RentServer, SaveOrder, Step, Wanted},
            fingerprint,
        },
    },
    run,
    testing::Team,
};
use podnest_core::{ContainerCommand, ContainerSpec, Error, Mount, Secret, new_id};
use podnest_db::{
    Db,
    entities::{alerts, jobs, servers},
    kinds::{AlertState, ConnectionKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    testing::both,
};
use podnest_engine::{
    host::{ENVIRONMENT, Host, LocalHost, ServerUsage, Task},
    monitoring::{self, Watch},
    network::{Reach, network_name, next_subnet},
    routes::{Caddy, Site, SiteTarget, Tls},
    servers::{Login, Places, Servers, SshHost, first_contact},
};
use tokio::io::AsyncReadExt;

use machine::{CADDY, IMAGE, Machine, config, docker, there};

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

    // As many old lines as somebody can ask for.
    let many = ["sh", "-c", "seq 45000 > /proc/1/fd/1"].map(str::to_owned);
    assert_eq!(host.exec(&id, &many).await.unwrap().exit_code, 0);
    let last = host.last_logs(&id, 40_000).await.unwrap().try_collect::<Vec<_>>().await.unwrap();
    assert_eq!((last.len(), &*last[0].text, &*last[39_999].text), (40_000, "5001", "45000"));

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

/// Needs `PODNEST_TEST_SECOND_DOCKER`, best one in a privileged container, which then is the server.
/// It only reads there.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a privileged container and a second Docker"]
async fn a_scheduled_command_runs_on_the_other_server_itself() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    let command = ["/bin/sh", "-c", "hostname; id -u; echo end"].map(str::to_owned);
    let mut said = String::new();
    let mut output = host.run_on_server(Task::Job, &command).await.unwrap();
    output.read_to_string(&mut said).await.unwrap();
    let name = there(&["info", "-f", "{{.Name}}"]).unwrap();
    assert_eq!(said, format!("{name}\n0\nend\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_says_too_much_is_given_up() {
    let machine = Machine::start(&[]).await;
    let host = machine.host("root").await;
    host.disk().await.unwrap();
    let endless = "printf '#!/bin/sh\nhead -c 100000000 /dev/zero\n' > /usr/local/bin/df; chmod +x \
                   /usr/local/bin/df";
    docker(&["exec", &machine.name, "sh", "-c", endless]);
    let error = format!("{:?}", host.disk().await.unwrap_err());
    assert!(error.contains("wrote too much"), "{error}");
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
        let (machine, places) = Machine::with_places(folder.path()).await;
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
            dashboard_domain: None,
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

/// The container that stands for Caddy on Podnest's own server. It never runs.
struct Front(String);

impl Front {
    fn of(image: &str) -> Self {
        let front = Self(format!("podnest-test-{}", new_id("front")));
        front.change(image);
        front
    }

    fn change(&self, image: &str) {
        Command::new("docker").args(["rm", "-f", &self.0]).output().ok();
        docker(&["create", "--name", &self.0, image]);
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", &self.0]).output().ok();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_server_gets_the_caddy_of_podnests_own_server() {
    both(|db| async move {
        // The same Caddy under another name, and something that is none.
        let name = new_id("front").to_lowercase();
        let (next, broken) =
            (format!("podnest-test-{name}:two"), format!("podnest-test-{name}:no"));
        for (image, name) in [(CADDY, &next), (IMAGE, &broken)] {
            docker(&["tag", image, name]);
            there(&["tag", image, name]).unwrap();
        }
        let front = Front::of(CADDY);
        let mut install = Install::new(db, "root").await;
        let local = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config()));
        let caddy = Caddy::new("/nowhere".into()).with_container(&front.0);
        install.servers = Servers::new(install.cx.clone(), config(), local, caddy)
            .with_places(install.places.clone());
        let checks = async || {
            let checks = jobs::Entity::find().filter(jobs::Column::ServerId.eq(&install.id));
            checks.all(install.cx.db.read()).await.unwrap().len()
        };
        let caddy = &install.places.caddy;
        let state = |format: &str| there(&["inspect", "-f", format, caddy]).unwrap();
        let (image, id) = ("{{.Config.Image}}", "{{.Id}}");

        install.servers.check(&install.id).await.unwrap();
        assert_eq!(state(image), CADDY);
        let first = state(id);
        let host = install.servers.host(&install.id).await.unwrap();
        let env = Env::new(&*host).await;
        let web =
            env.spec("web", "mkdir /www; echo hi > /www/index.html; exec httpd -f -p 8080 -h /www");
        let container = web.name.clone();
        host.start(&web).await.unwrap();
        let other = install.servers.caddy(&install.id).await.unwrap();
        other.join(&env.0).await.unwrap();
        let site = Site {
            host: "shop.test".into(),
            path: None,
            to: SiteTarget::App {
                environment_id: env.0.clone(),
                container,
                port: 8080,
                https: false,
            },
            below: Vec::new(),
            part: None,
            headers: BTreeMap::new(),
            gate: None,
            log: None,
            sleep: None,
            rules: Default::default(),
        };
        other.apply(&[site], &Tls::Off).await.unwrap();
        let visit = || {
            let ask = ["exec", caddy, "wget", "-qO-", "--header", "Host: shop.test"];
            there(&[&ask[..], &["http://127.0.0.1/"]].concat())
        };
        assert_eq!(visit().unwrap(), "hi");

        // Nothing is new, so nothing is replaced.
        install.look().await;
        let before = checks().await;
        install.servers.check(&install.id).await.unwrap();
        assert_eq!(state(id), first);

        // A person said yes to the next one on Podnest's own server.
        front.change(&next);
        install.look().await;
        assert_eq!(checks().await, before + 1);
        install.servers.check(&install.id).await.unwrap();
        assert_eq!(state(image), next);
        assert_eq!(visit().unwrap(), "hi");
        let second = state(id);
        install.look().await;
        assert_eq!(checks().await, before + 1);

        // One that does not start. The sites stay, and it is not tried again.
        front.change(&broken);
        let error = install.servers.check(&install.id).await.unwrap_err();
        assert!(error.public_message().contains("The old one is back"), "{error}");
        assert_eq!((state(id), visit().unwrap()), (second.clone(), "hi".into()));
        install.servers.check(&install.id).await.unwrap();
        assert_eq!(state(id), second);

        // The engine or the server stopped in the middle.
        let old = format!("{caddy}-old");
        there(&["stop", caddy]).unwrap();
        there(&["rename", caddy, &old]).unwrap();
        install.servers.check(&install.id).await.unwrap();
        assert_eq!((state(id), visit().unwrap()), (second.clone(), "hi".into()));

        // Or just before the old one was removed.
        there(&["create", "--name", &old, CADDY]).unwrap();
        install.servers.check(&install.id).await.unwrap();
        assert_eq!((state(id), visit().unwrap()), (second, "hi".into()));
        assert!(there(&["inspect", &old]).is_err());

        // Whoever stopped it on purpose keeps it stopped.
        there(&["update", "--restart", "no", caddy]).unwrap();
        there(&["stop", caddy]).unwrap();
        front.change(CADDY);
        install.servers.check(&install.id).await.unwrap();
        assert_eq!((state(image), state("{{.State.Running}}")), (next.clone(), "false".into()));

        let names = there(&["ps", "-a", "--format", "{{.Names}}"]).unwrap();
        assert!(!names.contains(&format!("{caddy}-")), "{names}");
        there(&["rm", "-fv", caddy]).unwrap();
        for name in [&next, &broken] {
            there(&["rmi", name]).ok();
        }
    })
    .await;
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
    // Apps there cannot reach its private network.
    let rules = docker(&["exec", &install.machine.name, "iptables", "-t", "mangle", "-S"]);
    for hook in ["FORWARD -i podnest-+ -j PODNEST-OUT", "INPUT -i podnest-+ -j PODNEST-HOST"] {
        assert_eq!(rules.matches(hook).count(), 1, "{rules}");
    }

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
        path: None,
        below: Vec::new(),
        part: None,
        to: SiteTarget::App { environment_id: env.0.clone(), container, port: 8080, https: false },
        headers: BTreeMap::new(),
        gate: None,
        log: None,
        sleep: None,
        rules: Default::default(),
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

#[tokio::test(flavor = "multi_thread")]
async fn a_server_gets_what_is_new_after_an_update_of_podnest() {
    both(|db| async move {
        let mut install = Install::new(db, "root").await;
        let checks = async |install: &Install| {
            let checks = jobs::Entity::find().filter(jobs::Column::ServerId.eq(&install.id));
            checks.all(install.cx.db.read()).await.unwrap().len()
        };
        install.look().await;
        assert_eq!(checks(&install).await, 0, "nobody had it checked yet");
        install.servers.check(&install.id).await.unwrap();
        install.look().await;
        assert_eq!(checks(&install).await, 0, "it was just made ready");

        let local = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &config()));
        let caddy = Caddy::new("/nowhere".into());
        install.servers = Servers::new(install.cx.clone(), config(), local, caddy)
            .with_places(install.places.clone());
        let rename = async |from: &str, to: &str| {
            let tx = install.cx.db.begin_write().await.unwrap();
            tx.execute_unprepared(&format!("ALTER TABLE {from} RENAME TO {to}")).await.unwrap();
            tx.commit().await.unwrap();
        };
        rename("jobs", "jobs_away").await;
        assert_eq!(install.look().await, ONLINE, "one job that cannot be saved stops nothing");
        rename("jobs_away", "jobs").await;
        install.look().await;
        install.look().await;
        assert_eq!(checks(&install).await, 1, "it was tried again, and then only once");

        // The job failed, or was never done.
        install.team.clock.advance(Duration::from_secs(3600));
        install.look().await;
        install.look().await;
        assert_eq!(checks(&install).await, 2, "one more an hour later");
        install.servers.check(&install.id).await.unwrap();
        install.team.clock.advance(Duration::from_secs(3600));
        install.look().await;
        assert_eq!(checks(&install).await, 2, "it worked");

        // It may have restarted, and without systemd the rules are gone then.
        docker(&["pause", &install.machine.name]);
        assert_eq!(install.look().await, ONLINE, "one miss is not lost yet");
        docker(&["unpause", &install.machine.name]);
        install.look().await;
        install.look().await;
        assert_eq!(checks(&install).await, 3, "it did not answer for a moment");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_its_firewall_gets_no_apps() {
    let machine = Machine::start(&[]).await;
    docker(&["exec", &machine.name, "sh", "-c", "rm $(command -v iptables-restore)"]);
    let places =
        Places { caddy: new_id("never"), check_ports: String::new(), ..Default::default() };
    let host = SshHost::with_places(machine.login("root").await, &config(), places).unwrap();
    let error = host.set_up(None).await.unwrap_err();
    let message = error.public_message();
    assert!(message.contains("firewall") && message.contains("not found"), "{message}");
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
            ..Default::default()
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

    let command = ContainerCommand::new(sh(r#"printf '%s ' "$KEY"; cat"#)).env("KEY", "o'n\"e $1");
    assert_eq!(host.exec_with(&id, &command).await.unwrap().out, b"o'n\"e $1 ");
    let input = Box::pin(std::io::Cursor::new(b"two".to_vec()));
    let mut read = host.exec_stream_with(&id, &command, Some(input)).await.unwrap();
    let mut both = String::new();
    read.read_to_string(&mut both).await.unwrap();
    assert_eq!(both, "o'n\"e $1 two");

    assert_eq!(host.volumes(&env.0).await.unwrap(), std::slice::from_ref(&volume));
    assert!(!host.images("busybox").await.unwrap().is_empty());
    host.remove(&id).await.unwrap();
    host.remove_volume(&volume).await.unwrap();
    assert!(there(&["volume", "inspect", &volume]).is_err());
    host.remove_network(&env.0, "podnest-caddy").await.unwrap();
    assert!(there(&["network", "inspect", &network_name(&env.0)]).is_err());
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
async fn half_an_image_is_never_taken_for_a_whole_one() {
    let machine = Machine::start(&[]).await;
    if there(&["image", "inspect", CADDY]).is_err() {
        there(&["pull", "-q", CADDY]).unwrap();
    }
    let host = machine.host("root").await;
    let mut image = host.save_image(CADDY).await.unwrap();
    image.read_exact(&mut [0; 1024]).await.unwrap();
    machine.signal_connections("KILL");
    let error = image.read_to_end(&mut Vec::new()).await.expect_err("half an image passed");
    assert!(format!("{error:?}").contains("broke off"), "{error:?}");
    // The next try is on a new connection.
    let mut whole = Vec::new();
    host.save_image(CADDY).await.unwrap().read_to_end(&mut whole).await.unwrap();
    assert!(whole.len() > 10_000_000);
    let missing = host.save_image("podnest-app/nothing:here").await.err().unwrap();
    assert!(matches!(missing, Error::NotFound { .. }), "{missing:?}");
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

impl Install {
    async fn credentials(&self) -> Credentials {
        Credentials::open(&self.cx.secrets, &self.row().await).unwrap()
    }

    /// Orders another key, and returns the error of the check that follows.
    async fn change_key(&self, remove_old: bool) -> Option<String> {
        let change = ChangeServerKey::new(&self.id, None, remove_old).unwrap();
        done(run(&self.cx, &self.team.owner, change).await);
        self.servers.check(&self.id).await.err().map(|error| error.public_message())
    }

    async fn lets_in(&self, user: &str, key: &Credentials) -> bool {
        let login = self.machine.login(user).await;
        let login = Login { private_key: key.private_key.clone(), ..login };
        SshHost::new(login, &config()).unwrap().list().await.is_ok()
    }

    fn shell(&self, script: &str) -> String {
        docker(&["exec", &self.machine.name, "sh", "-c", script])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_takes_the_place_of_the_old_one() {
    for (user, home) in [("root", "/root"), ("deploy", "/home/deploy")] {
        both(|db| async move {
            let install = Install::new(db, user).await;
            install.servers.check(&install.id).await.unwrap();
            let first = install.credentials().await;
            let file = format!("{home}/.ssh/authorized_keys");
            let middle = first.public_key.split(' ').nth(1).unwrap();
            // Others sign in here too, and Podnest may do so only from some addresses.
            let others = "# Keys of the team\nssh-ed25519 AAAAother it\\s me";
            install.shell(&format!(
                "printf '%s\\n' '{others}' >{file}; printf 'from=\"*.*.*.*\" ssh-ed25519 {middle} old' >>{file}"
            ));
            let rights = install.shell(&format!("ls -ln {file} | cut -d' ' -f1-4"));

            assert_eq!(install.change_key(false).await, None);
            let second = install.credentials().await;
            assert_ne!(first.public_key, second.public_key);
            assert!(second.next.is_none() && install.row().await.status == ONLINE);
            assert!(install.lets_in(user, &first).await && install.lets_in(user, &second).await);

            assert_eq!(install.change_key(true).await, None);
            let third = install.credentials().await;
            assert!(third.next.is_none() && third.retired.is_empty());
            assert!(!install.lets_in(user, &second).await, "the old key still opens it");
            assert!(install.lets_in(user, &third).await);
            let now = install.shell(&format!("cat {file}"));
            let expected = format!(
                "{others}\nfrom=\"*.*.*.*\" ssh-ed25519 {middle} old\nfrom=\"*.*.*.*\" {}",
                third.public_key
            );
            assert_eq!(now, expected);
            assert_eq!(install.shell(&format!("ls -ln {file} | cut -d' ' -f1-4")), rights);
            assert_eq!(install.shell(&format!("ls {home}/.ssh")), "authorized_keys");
            // Those who ask for it from now on sign in with it.
            install.servers.host(&install.id).await.unwrap().disk().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_does_not_work_changes_nothing() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        let before = install.credentials().await;
        let keys = install.shell("cat /root/.ssh/authorized_keys");
        // The SSH server looks for keys in another place than this.
        install.shell(
            "printf '#!/bin/sh\\necho root:x:0:0:root:/elsewhere:/bin/sh\\n' >/usr/local/bin/getent; \
             chmod +x /usr/local/bin/getent",
        );
        let error = install.change_key(true).await.expect("it fails");
        assert!(error.contains("the old one still works"), "{error}");
        let after = install.credentials().await;
        assert_eq!(before.public_key, after.public_key);
        assert!(after.next.is_none() && after.retired.is_empty());
        assert_eq!(install.shell("cat /root/.ssh/authorized_keys /elsewhere/.ssh/*"), keys);
        install.servers.check(&install.id).await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_may_not_run_commands_is_not_used() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        let first = install.credentials().await;
        for instead in ["true", "sleep 600"] {
            // It signs in, but the server then does something else. Others need that line.
            let own = Credentials::generate().unwrap();
            let line = format!("command=\"{instead}\" {}", own.public_key);
            install.shell(&format!("printf '\\n%s\\n' '{line}' >>/root/.ssh/authorized_keys"));
            let change = ChangeServerKey::new(&install.id, Some(own.private_key), true).unwrap();
            done(run(&install.cx, &install.team.owner, change).await);
            let error = install.servers.check(&install.id).await.unwrap_err().public_message();
            assert!(error.contains("the old one still works"), "{error}");
            let now = install.credentials().await;
            assert!(now.public_key == first.public_key && now.next.is_none());
            assert!(install.shell("cat /root/.ssh/authorized_keys").lines().any(|one| one == line));
            install.servers.check(&install.id).await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_key_that_stays_is_named_until_it_is_gone() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        let first = install.credentials().await;
        let middle = first.public_key.split(' ').nth(1).unwrap();
        // Nothing that takes the old key away can be saved.
        install.shell(&format!(
            "printf '#!/bin/sh\\ncase \"$2\" in *.podnest-new) grep -qF {middle} \"$2\" || exit 1 ;; esac\\nexec /bin/mv \"$@\"\\n' \
             >/usr/local/bin/mv; chmod +x /usr/local/bin/mv"
        ));
        let mut error = install.change_key(true).await.expect("the old key stays");
        for _ in 0..2 {
            assert!(error.contains(middle) && error.contains("could not be removed"), "{error}");
            let now = install.credentials().await;
            assert!(now.public_key != first.public_key && now.retired.len() == 1);
            // The server works all the same.
            assert_eq!(install.row().await.status, ONLINE);
            assert!(install.lets_in("root", &first).await);
            error = install.servers.check(&install.id).await.unwrap_err().public_message();
        }
        install.shell("rm /usr/local/bin/mv");
        install.servers.check(&install.id).await.unwrap();
        assert!(install.credentials().await.retired.is_empty());
        assert!(!install.lets_in("root", &first).await);
        assert_eq!(install.shell("ls /root/.ssh"), "authorized_keys");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_in_the_second_file_count_too() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        install.shell(
            "cd /root/.ssh; sed 's/^ssh-/from=\"*.*.*.*\" ssh-/' authorized_keys >authorized_keys2; \
             chmod 600 authorized_keys2; rm authorized_keys",
        );
        assert_eq!(install.change_key(true).await, None);
        let now = install.credentials().await.public_key;
        let file = install.shell("cat /root/.ssh/authorized_keys");
        assert_eq!(file, format!("from=\"*.*.*.*\" {now}"));
        assert_eq!(install.shell("cat /root/.ssh/authorized_keys2"), "");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_key_is_replaced_by_one_that_a_person_adds() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        install.servers.check(&install.id).await.unwrap();
        install.shell("echo >/root/.ssh/authorized_keys");
        let error = install.change_key(true).await.expect("it fails");
        let next = install.credentials().await.next.expect("it waits").public_key;
        assert!(error.contains(&next), "{error}");
        install.shell(&format!("echo '{next}' >/root/.ssh/authorized_keys"));
        install.servers.check(&install.id).await.unwrap();
        let now = install.credentials().await;
        assert!(now.public_key == next && now.next.is_none() && now.retired.is_empty());
    })
    .await;
}

/// A network in which a server has a name that only the others in it know.
struct Hidden(String);

impl Hidden {
    fn new(inside: &Machine, door: &Machine) -> Self {
        let net = Self(format!("podnest-test-{}", new_id("hidden")));
        docker(&["network", "create", &net.0]);
        docker(&["network", "connect", "--alias", "inside", &net.0, &inside.name]);
        docker(&["network", "connect", &net.0, &door.name]);
        net
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let all = "{{range .Containers}}{{.Name}} {{end}}";
        for name in docker(&["network", "inspect", "-f", all, &self.0]).split_whitespace() {
            docker(&["network", "disconnect", "-f", &self.0, name]);
        }
        docker(&["network", "rm", &self.0]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_only_another_one_reaches_is_set_up_through_it() {
    both(|db| async move {
        // `install.machine` is the one inside.
        let install = Install::new(db, "root").await;
        let (cx, owner, servers) = (&install.cx, &install.team.owner, &install.servers);
        let door = Machine::start(&[]).await;
        let _net = Hidden::new(&install.machine, &door);
        let edit = UpdateServer {
            id: install.id.clone(),
            host: Some("inside".into()),
            port: Some(22),
            ..Default::default()
        };
        done(run(cx, owner, edit).await);
        servers.check(&install.id).await.expect_err("nobody here knows that name");

        let key = door.login("deploy").await.private_key;
        let port = door.port.into();
        let add = AddServer::new(None, "Door", "127.0.0.1", port, "deploy", Some(key)).unwrap();
        let via_id = add.id().to_owned();
        done(run(cx, owner, add).await);
        let edit = UpdateServer {
            id: install.id.clone(),
            via_id: Some(via_id.clone()),
            ..Default::default()
        };
        done(run(cx, owner, edit).await);
        let error = servers.check(&install.id).await.unwrap_err().public_message();
        assert!(error.contains("Door") && error.contains("Check it first"), "{error}");

        // As if it was checked. Setting it up too would take long.
        let host_key = first_contact("127.0.0.1", door.port).await.unwrap();
        done(run(cx, owner, SaveHostKey { id: via_id, host_key }).await);
        servers.check(&install.id).await.unwrap();
        assert_eq!(install.row().await.status, ONLINE);

        // It is the server inside, and its Docker works too.
        let shown = install.credentials().await.host_key.unwrap();
        let inside = first_contact("127.0.0.1", install.machine.port).await.unwrap();
        assert_eq!(shown, inside);
        let host = servers.host(&install.id).await.unwrap();
        host.list().await.unwrap();

        // The one in between restarts, and everything goes on after that.
        door.signal_connections("KILL");
        host.disk().await.unwrap();
        docker(&["stop", "-t", "1", &door.name]);
        let error = host.disk().await.unwrap_err().public_message();
        assert!(error.contains("through the server 127.0.0.1"), "{error}");
        docker(&["start", &door.name]);
        door.wait().await;
        host.disk().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_in_between_that_lets_nobody_through_is_named() {
    let (inside, door) =
        (Machine::start(&[]).await, Machine::start(&["AllowTcpForwarding=no"]).await);
    let _net = Hidden::new(&inside, &door);
    let through = async |door: &Machine, host: &str| {
        let via = Some(Box::new(door.login("root").await));
        let login = Login { host: host.into(), port: 22, via, ..inside.login("root").await };
        let host = SshHost::new(login, &config()).unwrap();
        host.list().await.map(drop).map_err(|error| error.public_message())
    };
    let error = through(&door, "inside").await.unwrap_err();
    assert!(error.contains("AllowTcpForwarding"), "{error}");

    let door = Machine::start(&[]).await;
    docker(&["network", "connect", &_net.0, &door.name]);
    through(&door, "inside").await.unwrap();
    let error = through(&door, "nobody").await.unwrap_err();
    assert!(error.contains("nobody does not answer 127.0.0.1"), "{error}");
    // Another machine at that address.
    let via = Some(Box::new(door.login("root").await));
    let host_key = Credentials::generate().unwrap().public_key;
    let login =
        Login { host: "inside".into(), port: 22, via, host_key, ..inside.login("root").await };
    let host = SshHost::new(login, &config()).unwrap();
    let error = host.list().await.unwrap_err().public_message();
    assert!(error.contains("another key than before"), "{error}");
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
    let error = host.set_up(None).await.unwrap_err();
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

/// Its cloud says that it runs, but its SSH starts a little later.
#[tokio::test(flavor = "multi_thread")]
async fn a_rented_server_is_set_up_once_its_ssh_starts() {
    both(|db| async move {
        let install = Install::new(db, "root").await;
        let (cx, owner) = (&install.cx, &install.team.owner);
        let token = [("api_token".to_owned(), Some(Secret::from("unused")))].into();
        let cloud = CreateConnection::new(
            install.team.id.clone(),
            ConnectionKind::Cloud,
            "hetzner".into(),
            "Our cloud".into(),
            token,
        );
        let Outcome::Done { value: cloud, .. } = run(cx, owner, cloud).await.unwrap() else {
            panic!("it waits for approval")
        };
        let what = Wanted {
            connection_id: cloud.id,
            location: "fsn1".into(),
            size: "cx23".into(),
            image: "ubuntu-24.04".into(),
            monthly_price: None,
            order_key: new_id("order"),
        };
        let rent = RentServer::new(None, "Rented", what);
        let rent = rent.unwrap();
        let id = rent.id().to_owned();
        done(run(cx, owner, rent).await);

        // The order itself is tested in rent.rs. Here the cloud has just answered.
        let address = Step::Address("localhost".into());
        for step in [Step::Send, Step::Place("42".into()), address] {
            done(run(cx, &Actor::system("engine"), SaveOrder { id: id.clone(), step }).await);
        }
        let port = Some(install.machine.port.into());
        done(run(cx, owner, UpdateServer { id: id.clone(), port, ..Default::default() }).await);
        let row = servers::Entity::find_by_id(&id).one(cx.db.read()).await.unwrap().unwrap();
        let key = Credentials::open(&cx.secrets, &row).unwrap().public_key;
        let machine = &install.machine.name;
        let add = format!("echo '{key}' >>/root/.ssh/authorized_keys");
        docker(&["exec", machine, "sh", "-c", &add]);
        docker(&["stop", "-t", "1", machine]);

        let start = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            docker(&["start", machine]);
        };
        let (checked, ()) = tokio::join!(install.servers.check(&id), start);
        checked.unwrap();
        let row = servers::Entity::find_by_id(&id).one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!(row.status, ONLINE);
    })
    .await;
}
