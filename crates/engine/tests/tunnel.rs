//! The real tunnel program and a real Caddy, against a stand-in for Cloudflare. Needs Docker.

use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use podnest_actions::{
    Cx, LOCAL_SERVER, Outcome,
    areas::{
        projects::CreateProject,
        tunnel::{self, Login, OpenWhenAway, Status, SwitchTunnelOff, SwitchTunnelOn, TunnelState},
    },
    run,
    testing::Team,
};
use podnest_core::{Config, Secret, new_id};
use podnest_db::{
    entities::{alerts, domains, environments, jobs, notification_targets, services},
    kinds::{AlertState, JobState, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::{Caddy, Site, SiteTarget},
    tunnel::{Follower, Tunnel},
    work::Work,
};
use tokio::time::sleep;

mod account;
mod edge;

use account::Account;
use edge::Edge;

const CADDY: &str = "caddy:2.11.9-alpine";
const PYTHON: &str = "python:3.14-alpine";

/// Repeats the request's headers.
const APP: &str = "
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    def do_GET(self):
        body = f'this is the app at {self.path}\\n{self.headers}'.encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
ThreadingHTTPServer(('0.0.0.0', 8080), App).serve_forever()";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn token(secret: &str) -> Secret {
    let id = "6ff42ae2-765d-4adf-8112-31c55c1551ef";
    let json = format!(r#"{{"a":"account","t":"{id}","s":"{}"}}"#, STANDARD.encode(secret));
    STANDARD.encode(json).into()
}

/// A server with one app, a Caddy and a tunnel, which is still off. No port is open.
struct World {
    id: String,
    dir: tempfile::TempDir,
    caddy: Caddy,
    tunnel: Tunnel,
    edge: Edge,
}

impl World {
    async fn new() -> Self {
        static COUNT: AtomicU8 = AtomicU8::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("tn{}x{count}", std::process::id());
        let dir = tempfile::tempdir().unwrap();
        for name in ["run", "config"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let start = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"}}"#;
        std::fs::write(dir.path().join("caddy.json"), start).unwrap();

        let edge = Edge::start(&format!("http://{id}-caddy:80")).await;
        // The only difference to the real program is whom it connects to.
        let image = format!("{id}-cloudflared");
        std::fs::write(dir.path().join("edge.pem"), &edge.certificate).unwrap();
        let recipe = format!(
            "FROM {}\nCOPY --chmod=644 edge.pem /edge.pem\n\
             ENV TUNNEL_EDGE=10.210.{count}.1:{} TUNNEL_CACERT=/edge.pem \
             TUNNEL_TRANSPORT_PROTOCOL=http2 TUNNEL_NO_PRECHECKS=true\n",
            podnest_engine::tunnel::IMAGE,
            edge.port
        );
        std::fs::write(dir.path().join("Dockerfile"), recipe).unwrap();
        docker(&["build", "-q", "-t", &image, dir.path().to_str().unwrap()]);

        let caddy =
            Caddy::new(dir.path().join("run/admin.sock")).with_container(format!("{id}-caddy"));
        let config = Config::from_env().unwrap();
        let host = Arc::new(LocalHost::from_env(&config).unwrap());
        let tunnel = Tunnel::new(host, caddy.clone()).stand_in(&id, count, &image);
        let world = Self { id, dir, caddy, tunnel, edge };
        docker(&["network", "create", "--label", &world.id, &format!("podnest-{}-env", world.id)]);
        world.start_caddy();
        world.start_app().await;
        world.serve_sites().await;
        world
    }

    fn start_caddy(&self) {
        // As the user running the tests, so that they can open the socket and clean up.
        let owner = self.dir.path().metadata().unwrap();
        let mount = |from: &str, to: &str| format!("{}:{to}", self.dir.path().join(from).display());
        docker(&[
            "run",
            "-d",
            "--name",
            &format!("{}-caddy", self.id),
            "--label",
            &self.id,
            "--network",
            &format!("podnest-{}-env", self.id),
            "--user",
            &format!("{}:{}", owner.uid(), owner.gid()),
            "-v",
            &mount("run", "/run/caddy"),
            "-v",
            &mount("config", "/config"),
            "-v",
            &mount("caddy.json", "/caddy.json:ro"),
            CADDY,
            "caddy",
            "run",
            "--config",
            "/caddy.json",
        ]);
    }

    async fn start_app(&self) {
        let app = format!("{}-app", self.id);
        docker(&[
            "run",
            "-d",
            "--name",
            &app,
            "--label",
            &self.id,
            "--network",
            &format!("podnest-{}-env", self.id),
            PYTHON,
            "python",
            "-c",
            APP,
        ]);
        let ready = "import socket; socket.create_connection(('127.0.0.1', 8080), 1)";
        for _ in 0..100 {
            let check = Command::new("docker").args(["exec", &app, "python", "-c", ready]).output();
            if check.unwrap().status.success() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the app did not start");
    }

    async fn serve_sites(&self) {
        let site = Site {
            host: "shop.test".into(),
            path: None,
            below: Vec::new(),
            part: None,
            to: SiteTarget::App {
                environment_id: format!("{}-env", self.id),
                container: format!("{}-app", self.id),
                port: 8080,
                https: false,
            },
            headers: BTreeMap::new(),
            gate: None,
            log: None,
            sleep: None,
            rules: Default::default(),
        };
        let start = Instant::now();
        while let Err(error) =
            self.caddy.apply(std::slice::from_ref(&site), &self.tunnel.tls()).await
        {
            assert!(start.elapsed() < Duration::from_secs(10), "{error}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn wait_until_connected(&self) {
        let start = Instant::now();
        while self.tunnel.state().await.unwrap() != TunnelState::Connected {
            if start.elapsed() > Duration::from_secs(20) {
                let logs = Command::new("docker").args(["logs", &self.container()]).output();
                panic!("the tunnel does not connect: {logs:?}");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    fn container(&self) -> String {
        format!("podnest-{}", self.id)
    }

    /// Whether Caddy still serves HTTPS itself, for visitors who come without the tunnel.
    fn redirects_itself(&self, host: &str) -> bool {
        let config = self.config();
        assert!(config.contains(host), "{config}");
        config.contains(":443")
    }

    /// What Caddy uses now.
    fn config(&self) -> String {
        let socket = self.dir.path().join("run/admin.sock");
        let out = Command::new("curl")
            .args(["-sS", "http://caddy/config/", "-H", "Host;", "--unix-socket"])
            .arg(socket)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The IDs of the tunnel's containers and networks.
    fn left(&self) -> String {
        let name = format!("name=^/?{}$", self.container());
        docker(&["ps", "-aq", "--filter", &name])
            + &docker(&["network", "ls", "-q", "--filter", &name.replace("/?", "")])
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let run = |args: &[&str]| Command::new("docker").args(args).output();
        let _ = run(&["rm", "-f", "-v", &self.container()]);
        for name in ["caddy", "app"] {
            let _ = run(&["rm", "-f", "-v", &format!("{}-{name}", self.id)]);
        }
        let _ = run(&["network", "rm", &format!("podnest-{}-env", self.id), &self.container()]);
        let _ = run(&["rmi", "-f", &format!("{}-cloudflared", self.id)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_is_reachable_through_the_tunnel() {
    let world = World::new().await;
    world.tunnel.switch_on(&token("open sesame")).await.unwrap();
    world.wait_until_connected().await;
    assert!(world.edge.signed_in_with(b"open sesame"));

    let answer = world.edge.visit("shop.test", "/cart?a=b", &[]).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.body.starts_with("this is the app at /cart?a=b\n"), "{}", answer.body);
    let headers = answer.body.to_lowercase();
    assert!(headers.contains("x-forwarded-for: 203.0.113.7"), "{headers}");
    assert!(headers.contains("x-forwarded-proto: https"), "{headers}");

    let plain = world.edge.visit("shop.test", "/cart", &[("x-forwarded-proto", "http")]).await;
    assert_eq!((plain.status, plain.headers["location"].as_str()), (308, "https://shop.test/cart"));
    assert_eq!(world.edge.visit("unknown.test", "/", &[]).await.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_that_is_off_uses_no_memory() {
    let world = World::new().await;
    assert_eq!(world.tunnel.state().await.unwrap(), TunnelState::Off);
    // Switching off what was never on is fine.
    world.tunnel.switch_off().await.unwrap();
    assert_eq!(world.left(), "");

    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;
    assert_ne!(world.left(), "");
    world.tunnel.switch_off().await.unwrap();
    assert_eq!(world.tunnel.state().await.unwrap(), TunnelState::Off);
    assert_eq!(world.left(), "", "a container or a network is still there");

    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;
    assert_eq!(world.edge.visit("shop.test", "/", &[]).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_on_again_changes_only_what_is_different() {
    let world = World::new().await;
    let id = || docker(&["inspect", "-f", "{{.Id}}", &world.container()]);
    world.tunnel.switch_on(&token("one")).await.unwrap();
    let first = id();
    world.tunnel.switch_on(&token("one")).await.unwrap();
    assert_eq!(id(), first, "the tunnel was interrupted for nothing");

    // Somebody stopped it by hand.
    docker(&["stop", "-t", "0", &world.container()]);
    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;

    world.tunnel.switch_on(&token("the second")).await.unwrap();
    world.wait_until_connected().await;
    assert!(world.edge.signed_in_with(b"the second"));

    // An update of Caddy makes a new container, which is not in the tunnel's network yet.
    docker(&["rm", "-f", &format!("{}-caddy", world.id)]);
    world.start_caddy();
    world.serve_sites().await;
    world.tunnel.switch_on(&token("the second")).await.unwrap();
    assert_eq!(world.edge.visit("shop.test", "/", &[]).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tunnel_can_reach_nothing_but_caddy() {
    let world = World::new().await;
    world.tunnel.switch_on(&token("one")).await.unwrap();
    let inspect = |format: &str| docker(&["inspect", "-f", format, &world.container()]);
    assert_eq!(
        inspect("{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}"),
        world.container()
    );
    let members = docker(&[
        "network",
        "inspect",
        "-f",
        "{{range .Containers}}{{.Name}} {{end}}",
        &world.container(),
    ]);
    let mut members: Vec<_> = members.split_whitespace().collect();
    members.sort_unstable();
    let mut expected = [format!("{}-caddy", world.id), world.container()];
    expected.sort_unstable();
    assert_eq!(members, expected);

    assert_eq!(
        inspect(
            "{{.HostConfig.Privileged}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} \
             {{.HostConfig.SecurityOpt}} {{.HostConfig.Memory}} {{len .Mounts}} \
             {{.HostConfig.PortBindings}} {{.HostConfig.RestartPolicy.Name}}"
        ),
        "false true [ALL] [no-new-privileges] 268435456 0 map[] unless-stopped"
    );
    // Everybody on the server can see a program's arguments.
    assert!(!inspect("{{.Args}}").contains(token("one").expose()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused_before_anything_starts() {
    let world = World::new().await;
    for wrong in ["", "hunter2", "eyJhIjoieCJ9", "cloudflared tunnel run"] {
        let error = world.tunnel.switch_on(&wrong.to_owned().into()).await.unwrap_err();
        assert_eq!(error.code(), "invalid", "{wrong}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
    assert_eq!(world.left(), "");
    // Cloudflare's own page offers the token only inside a command.
    let command = format!("sudo cloudflared service install {}", token("one").expose());
    world.tunnel.switch_on(&command.into()).await.unwrap();
    world.wait_until_connected().await;
}

async fn switch_on(cx: &Cx, team: &Team, api_token: &str) {
    let login = Login::Account { api_token: api_token.into() };
    run(cx, &team.owner, SwitchTunnelOn::new(LOCAL_SERVER, login)).await.unwrap();
}

async fn switch_off(cx: &Cx, team: &Team) {
    run(cx, &team.owner, SwitchTunnelOff { server_id: LOCAL_SERVER.into() }).await.unwrap();
}

/// Looks again and again, as engine does, until the tunnel is connected.
async fn follow_until_connected(follower: &Follower, cx: &Cx) -> Status {
    for _ in 0..100 {
        let status = follower.look(cx).await.unwrap();
        if status.state == TunnelState::Connected {
            return status;
        }
        sleep(Duration::from_millis(200)).await;
    }
    panic!("the tunnel does not connect");
}

/// From the switch in the dashboard to a visited site, and back to nothing.
#[tokio::test(flavor = "multi_thread")]
async fn engine_follows_the_switch() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let account = Account::start(token("open sesame").expose()).await;
        let config = Config {
            dashboard_domain: Some("panel.shop.test".into()),
            apps_domain: Some("shop.test".into()),
            ..Config::default()
        };
        let follower = Follower::new(world.tunnel.clone(), &config).with_api(&account.address());

        // Never switched on: nothing is asked, made or started.
        assert_eq!(follower.look(&cx).await.unwrap(), Status::default());
        assert_eq!((account.requests().await, world.left()), (0, String::new()));

        switch_on(&cx, &team, "hunter2").await;
        let status = follow_until_connected(&follower, &cx).await;
        assert_eq!(status.problems, []);
        assert_eq!(account.hosts(), ["*.shop.test", "panel.shop.test"]);
        assert_eq!(account.origin().unwrap(), format!("http://{}-caddy:80", world.id));
        assert_eq!(world.edge.visit("shop.test", "/", &[]).await.status, 200);
        assert_eq!(tunnel::status(cx.db.read()).await.unwrap(), status);

        // When all is well, Cloudflare is left alone.
        let before = account.requests().await;
        follower.look(&cx).await.unwrap();
        assert_eq!(account.requests().await, before);

        switch_off(&cx, &team).await;
        assert_eq!(follower.look(&cx).await.unwrap(), Status::default());
        assert_eq!(world.left(), "");
        assert!(account.hosts().is_empty() && account.origin().is_none());
        let before = account.requests().await;
        follower.look(&cx).await.unwrap();
        assert_eq!(account.requests().await, before);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn problems_at_cloudflare_are_shown_and_solved() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let account = Account::start(token("one").expose()).await;
        let config = Config {
            dashboard_domain: Some("panel.shop.test".into()),
            apps_domain: Some("apps.shop.test".into()),
            ..Config::default()
        };
        let follower = Follower::new(world.tunnel.clone(), &config).with_api(&account.address());

        switch_on(&cx, &team, "wrong").await;
        let status = follower.look(&cx).await.unwrap();
        assert_eq!(status.problems.len(), 1);
        assert!(status.problems[0].message.contains("refused this token"), "{status:?}");
        assert_eq!(world.left(), "");

        // The right token, but one address is in use elsewhere, and one has no certificate.
        switch_on(&cx, &team, "hunter2").await;
        account.add_foreign_record("panel.shop.test");
        let status = follow_until_connected(&follower, &cx).await;
        let hosts: Vec<_> = status.problems.iter().map(|problem| problem.host.as_deref()).collect();
        assert_eq!(hosts, [Some("panel.shop.test"), Some("*.apps.shop.test")]);
        assert!(status.problems[1].message.contains("certificate"), "{status:?}");

        account.remove_foreign_record("panel.shop.test");
        let status = follower.look(&cx).await.unwrap();
        assert_eq!(status.problems.len(), 1, "{status:?}");

        // The token was deleted at Cloudflare. Switching off still works here.
        account.forget_token();
        switch_off(&cx, &team).await;
        assert_eq!(follower.look(&cx).await.unwrap(), Status::default());
        assert_eq!(world.left(), "");
    })
    .await;
}

/// Adds an app with a domain, without the checks of the real action.
async fn add_domain(cx: &Cx, team: &Team, host: &str) {
    let project = CreateProject::new(&team.id, host);
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let service_id = new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(service_id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.into()),
        kind: Set(ServiceKind::App),
        name: Set(host.into()),
        slug: Set(host.into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    domains::Entity::insert(domains::ActiveModel {
        id: Set(new_id("dom")),
        service_id: Set(service_id),
        host: Set(host.into()),
        status: Set("ok".into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn hosts(status: &Status) -> Vec<Option<&str>> {
    status.problems.iter().map(|problem| problem.host.as_deref()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn other_teams_get_no_record_in_the_owners_account() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let account = Account::start(token("one").expose()).await;
        let config =
            Config { dashboard_domain: Some("panel.shop.test".into()), ..Config::default() };
        let follower = Follower::new(world.tunnel.clone(), &config).with_api(&account.address());
        add_domain(&cx, &team, "a.shop.test").await;
        add_domain(&cx, &other, "login.shop.test").await;

        switch_on(&cx, &team, "hunter2").await;
        let status = follower.look(&cx).await.unwrap();
        assert_eq!(account.hosts(), ["a.shop.test", "panel.shop.test"]);
        assert_eq!(hosts(&status), [Some("login.shop.test")]);
        assert!(status.problems[0].message.contains("another team"), "{status:?}");

        // The Owner agrees by making the record. Podnest then leaves it alone.
        account.add_record("login.shop.test");
        assert_eq!(follower.look(&cx).await.unwrap().problems, []);
        switch_off(&cx, &team).await;
        follower.look(&cx).await.unwrap();
        assert_eq!(account.hosts(), ["login.shop.test"]);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_stays_at_cloudflare() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let account = Account::start(token("one").expose()).await;
        let follower =
            Follower::new(world.tunnel.clone(), &Config::default()).with_api(&account.address());
        for host in ["a.other.test", "b.shop.test"] {
            add_domain(&cx, &team, host).await;
        }
        switch_on(&cx, &team, "hunter2").await;
        follower.look(&cx).await.unwrap();
        assert_eq!(account.hosts(), ["a.other.test", "b.shop.test"]);

        // One of the domains leaves the account. The rest is still removed.
        account.remove_other_domain();
        switch_off(&cx, &team).await;
        assert_eq!(follower.look(&cx).await.unwrap(), Status::default());
        assert_eq!(account.hosts(), ["a.other.test"]);
        assert!(!account.has_tunnel());

        // The tunnel was made, but engine did not get to know it.
        account.delete_record("a.other.test");
        account.set_broken(true);
        switch_on(&cx, &team, "hunter2").await;
        follower.look(&cx).await.unwrap();
        assert!(account.has_tunnel());
        switch_off(&cx, &team).await;
        assert_eq!(follower.look(&cx).await.unwrap(), Status::default());
        assert!(!account.has_tunnel());

        // Without a dashboard domain, only a random part tells two installs apart.
        let names = account.names();
        assert_eq!(names.len(), 2);
        assert_ne!(names[0], names[1]);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_made_at_cloudflare_are_seen_within_an_hour() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let account = Account::start(token("one").expose()).await;
        let config = Config {
            dashboard_domain: Some("panel.shop.test".into()),
            apps_domain: Some("apps.shop.test".into()),
            ..Config::default()
        };
        let follower = Follower::new(world.tunnel.clone(), &config).with_api(&account.address());
        add_domain(&cx, &team, "x.nowhere.test").await;
        add_domain(&cx, &team, "y.nowhere.test").await;
        switch_on(&cx, &team, "hunter2").await;
        let status = follow_until_connected(&follower, &cx).await;
        let nowhere = [Some("x.nowhere.test"), Some("y.nowhere.test")];
        assert_eq!(hosts(&status), [nowhere[0], nowhere[1], Some("*.apps.shop.test")]);

        account.delete_record("panel.shop.test");
        account.order_certificate("*.apps.shop.test");
        let before = account.domain_requests().await;
        follower.look(&cx).await.unwrap();
        assert_eq!(account.domain_requests().await, before + 1, "one look asks once");
        assert_eq!(account.hosts(), ["*.apps.shop.test"]);

        team.clock.advance(Duration::from_secs(3600));
        let status = follower.look(&cx).await.unwrap();
        assert_eq!(account.hosts(), ["*.apps.shop.test", "panel.shop.test"]);
        assert_eq!(hosts(&status), nowhere);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_new_token_locks_nobody_out() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let follower = Follower::new(world.tunnel.clone(), &Config::default());
        let use_token = async |secret: &str| {
            let login = Login::Tunnel { token: token(secret) };
            run(&cx, &team.owner, SwitchTunnelOn::new(LOCAL_SERVER, login)).await.unwrap();
        };
        use_token("good").await;
        assert!(follow_until_connected(&follower, &cx).await.is_used);

        world.edge.refuse(Some(b"wrong"));
        use_token("wrong").await;
        // It may only be a short interruption.
        let status = follower.look(&cx).await.unwrap();
        assert!(status.is_used && status.state == TunnelState::Connecting, "{status:?}");
        team.clock.advance(Duration::from_secs(60));
        assert!(follower.look(&cx).await.unwrap().is_used);
        team.clock.advance(Duration::from_secs(60));
        assert!(!follower.look(&cx).await.unwrap().is_used);
        // It stays so until the tunnel is connected again, also with another wrong token.
        assert!(!follower.look(&cx).await.unwrap().is_used);
        use_token("wrong").await;
        assert!(!follower.look(&cx).await.unwrap().is_used);
        use_token("good").await;
        assert!(follow_until_connected(&follower, &cx).await.is_used);
    })
    .await;
}

/// The tunnel may be there to hide the server, so only a person opens it for direct visits.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_tunnel_opens_the_server_only_if_the_owner_allows_it() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        add_notification_target(&cx, &team).await;
        let follower = Follower::new(world.tunnel.clone(), &Config::default());
        let allow = async |allowed| {
            let action = OpenWhenAway { server_id: LOCAL_SERVER.into(), allowed };
            run(&cx, &team.owner, action).await.unwrap();
        };
        let login = Login::Tunnel { token: token("good") };
        run(&cx, &team.owner, SwitchTunnelOn::new(LOCAL_SERVER, login)).await.unwrap();
        follow_until_connected(&follower, &cx).await;

        // For example because somebody removed it at Cloudflare.
        world.edge.refuse(Some(b"good"));
        docker(&["restart", &world.container()]);
        assert!(follower.look(&cx).await.unwrap().is_used);
        assert_eq!(told(&cx).await, [""; 0]);
        for _ in 0..3 {
            team.clock.advance(Duration::from_secs(120));
            assert!(follower.look(&cx).await.unwrap().is_used);
        }
        let problems = tunnel::status(cx.db.read()).await.unwrap().problems;
        assert!(problems[0].message.contains("Nobody can reach"), "{problems:?}");
        // Once, not at every look.
        assert_eq!(told(&cx).await, ["tunnel.lost"]);
        assert_eq!(open_alerts(&cx).await, 1);

        allow(true).await;
        let open = follower.look(&cx).await.unwrap();
        assert!(!open.is_used && open.problems[0].message.contains("directly"), "{open:?}");
        allow(false).await;
        assert!(follower.look(&cx).await.unwrap().is_used);

        world.edge.refuse(None);
        docker(&["restart", &world.container()]);
        assert!(follow_until_connected(&follower, &cx).await.is_used);
        // Each time it opened or closed, the team heard about it.
        let all = ["tunnel.lost", "tunnel.lost", "tunnel.lost", "tunnel.back"];
        assert_eq!(told(&cx).await, all);
        assert_eq!(open_alerts(&cx).await, 0);
    })
    .await;
}

async fn add_notification_target(cx: &Cx, team: &Team) {
    let tx = cx.db.begin_write().await.unwrap();
    notification_targets::Entity::insert(notification_targets::ActiveModel {
        id: Set("ntf_1".into()),
        team_id: Set(team.id.clone()),
        name: Set("Chat".into()),
        provider: Set("webhook".into()),
        settings_sealed: Set(String::from("not read here").into()),
        events: Set(podnest_db::values::Json(serde_json::json!(["*"]))),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// The messages that wait to be sent to the team.
async fn told(cx: &Cx) -> Vec<String> {
    let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id).all(cx.db.read()).await.unwrap();
    let notices = jobs.iter().filter(|job| job.payload.0["handler"] == "notify");
    notices.map(|job| job.payload.0["notice"]["event"].as_str().unwrap().to_owned()).collect()
}

async fn open_alerts(cx: &Cx) -> usize {
    let open = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
    open.all(cx.db.read()).await.unwrap().len()
}

async fn until(wanted: TunnelState, state: &impl AsyncFn() -> TunnelState) {
    let start = Instant::now();
    while state().await != wanted {
        assert!(start.elapsed() < Duration::from_secs(30), "it is not {wanted:?}");
        sleep(Duration::from_millis(100)).await;
    }
}

/// The whole program: a person switches the tunnel, and visitors come through it.
#[tokio::test(flavor = "multi_thread")]
async fn the_program_starts_and_stops_the_tunnel() {
    both(|db| async move {
        let world = World::new().await;
        let (cx, team) = Team::new(db).await;
        let account = Account::start(token("one").expose()).await;
        let config = Config {
            dashboard_domain: Some("panel.shop.test".into()),
            tls_internal: true,
            certificate_email: None,
            proxies: Vec::new(),
            data_dir: world.dir.path().join("podnest"),
            ..Config::default()
        };
        let follower = Follower::new(world.tunnel.clone(), &config).with_api(&account.address());
        let host = Arc::new(LocalHost::from_env(&config).unwrap());
        let builder = Arc::new(Builder::new(&format!("{}-none", world.id), IDLE).unwrap());
        let engine = Engine::new(cx.clone(), config, host, world.caddy.clone(), builder);
        let engine = Arc::new(engine.with_tunnel(follower));
        // The world starts with the tunnel's settings in Caddy, which this install never had.
        engine.apply_routes(LOCAL_SERVER).await.unwrap();
        let work = Work::new(engine.clone());
        let finish = async || {
            for _ in 0..300 {
                work.look().await.unwrap();
                let open = jobs::Entity::find()
                    .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
                    .all(cx.db.read())
                    .await
                    .unwrap();
                if open.is_empty() {
                    return;
                }
                sleep(Duration::from_millis(100)).await;
            }
            panic!("the job does not end");
        };

        // A wrong token must not lock out people who reach this server directly.
        switch_on(&cx, &team, "wrong").await;
        finish().await;
        assert!(!tunnel::status(cx.db.read()).await.unwrap().is_used);
        assert!(world.redirects_itself("panel.shop.test"));

        switch_on(&cx, &team, "hunter2").await;
        finish().await;
        let status = tunnel::status(cx.db.read()).await.unwrap();
        assert!(status.is_used && status.state == TunnelState::Connected, "{status:?}");
        // No dashboard runs here, so Caddy's answer is that it cannot reach it.
        assert_eq!(world.edge.visit("panel.shop.test", "/", &[]).await.status, 502);

        // It loses its connection. Podnest says soon that it is back.
        world.edge.refuse(Some(b"one"));
        docker(&["restart", "-t", "0", &world.container()]);
        let later = Work::new(engine.clone());
        later.look().await.unwrap();
        let state = async || tunnel::status(cx.db.read()).await.unwrap().state;
        until(TunnelState::Connecting, &state).await;
        world.edge.refuse(None);
        docker(&["restart", "-t", "0", &world.container()]);
        until(TunnelState::Connected, &state).await;
        later.kill();

        // A new token that is wrong changes nothing for the visitors.
        switch_on(&cx, &team, "wrong").await;
        finish().await;
        assert!(tunnel::status(cx.db.read()).await.unwrap().is_used);
        assert_eq!(world.edge.visit("panel.shop.test", "/", &[]).await.status, 502);

        // It is lost. The server opens only when the owner allows it.
        world.edge.refuse(Some(b"one"));
        docker(&["restart", &world.container()]);
        let allow = async |allowed| {
            let action = OpenWhenAway { server_id: LOCAL_SERVER.into(), allowed };
            run(&cx, &team.owner, action).await.unwrap();
            finish().await;
        };
        allow(false).await;
        team.clock.advance(Duration::from_secs(120));
        allow(false).await;
        assert!(!world.redirects_itself("panel.shop.test"));
        allow(true).await;
        assert!(!tunnel::status(cx.db.read()).await.unwrap().is_used);
        assert!(world.redirects_itself("panel.shop.test"));

        // Switching off opens it too. `podnest-admin tunnel-off` relies on that.
        allow(false).await;
        assert!(!world.redirects_itself("panel.shop.test"));
        switch_off(&cx, &team).await;
        finish().await;
        assert_eq!(tunnel::status(cx.db.read()).await.unwrap(), Status::default());
        assert_eq!(world.left(), "");
        assert!(world.redirects_itself("panel.shop.test"));
    })
    .await;
}
